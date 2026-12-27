// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `filesystem_dacl.rs` in Microsoft's mxc at 0e7c3dd.

use super::{DaclError, cancelled};
use crate::fact::{DaclFailure, DaclOperation, DaclWin32Cause};
use crate::path::shown;
use crate::process::Scope;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

/// FNV-1a. Enough to keep mutex names apart; not a security boundary.
fn fnv1a64(s: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// [`windows_collision_key`](crate::path::windows_collision_key) must merge
/// aliases, including case and separator variants of the stamp store path,
/// to serialize writers. Stamp witnesses and capability names use unfolded
/// keys so a stamp cannot stand for a distinct object.
fn mutex_name_for(path: &Path) -> String {
    let key = crate::path::windows_collision_key(path.as_os_str());
    let h = fnv1a64(&key);
    format!("Local\\ral.sandbox.dacl.{h:016x}")
}

// A Win32 mutex must be released by the thread that acquired it.
pub(super) struct PathMutexGuard(
    OwnedHandle,
    std::marker::PhantomData<std::sync::MutexGuard<'static, ()>>,
);

/// Bound the wait for a wedged session.
const PATH_MUTEX_WAIT_MS: u32 = 30_000;
const SLICE_MS: u32 = 10;

impl PathMutexGuard {
    /// `cancel` ends the wait.
    pub(super) fn acquire(path: &Path, cancel: &Scope) -> Result<Self, DaclError> {
        let name = mutex_name_for(path);
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call; no security
        // attributes, not initially owned.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(super::acl::win32_io(
                path,
                DaclOperation::CreateMutex,
                &io::Error::last_os_error(),
            ));
        }
        // SAFETY: CreateMutexW returned a fresh, non-null handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut waited = 0;
        let wait = loop {
            cancelled(cancel)?;
            // SAFETY: `handle` is open.
            let wait = unsafe { WaitForSingleObject(handle.as_raw_handle(), SLICE_MS) };
            waited += SLICE_MS;
            if wait != WAIT_TIMEOUT || waited >= PATH_MUTEX_WAIT_MS {
                break wait;
            }
        };
        if wait == WAIT_OBJECT_0 {
            return Ok(Self(handle, std::marker::PhantomData));
        }
        if wait == WAIT_ABANDONED {
            // The previous holder died without releasing, but we own the
            // mutex all the same; an incomplete stamp has no witness.
            crate::dbg_trace!(
                "sandbox-win-dacl",
                "acquired abandoned mutex for {}: previous holder terminated without releasing",
                shown(path)
            );
            return Ok(Self(handle, std::marker::PhantomData));
        }
        let err = if wait == WAIT_TIMEOUT {
            DaclFailure::MutexTimeout {
                path: shown(path),
                timeout_ms: u64::from(PATH_MUTEX_WAIT_MS).into(),
            }
            .into()
        } else if wait == WAIT_FAILED {
            super::acl::win32_io(path, DaclOperation::WaitMutex, &io::Error::last_os_error())
        } else {
            DaclFailure::Win32 {
                path: shown(path),
                operation: DaclOperation::WaitMutex,
                cause: DaclWin32Cause::UnexpectedWaitResult(wait),
            }
            .into()
        };
        Err(err)
    }
}

impl Drop for PathMutexGuard {
    fn drop(&mut self) {
        // SAFETY: construction requires ownership of this mutex; Drop then closes it.
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
