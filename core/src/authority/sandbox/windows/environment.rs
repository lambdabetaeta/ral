//! `CreateProcessSecurityEnvironment`, Windows 11's sandbox by path. No import
//! library names it: it is found by name, and called here alone. Its shape is
//! that of microsoft/mxc's `secenv.rs` (MIT).

use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::LazyLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::core::{HRESULT, s, w};

use super::policy::Policy;
use crate::fact::{
    LaunchFailure, PrepareCause, PrepareFailure, PrepareStep, UnavailableFailure,
    UnsupportedConfinement,
};
use crate::process::launch::Confinement;

type Create = unsafe extern "system" fn(*const c_void, u32, u32, *mut HANDLE) -> HRESULT;
type Close = unsafe extern "system" fn(HANDLE);
type QuerySupport = unsafe extern "system" fn(*mut u64) -> HRESULT;

/// Paths that are denied, and paths that may only be listed.
const NEEDED: u64 = 0x1 | 0x4;

struct Api {
    create: Create,
    close: Close,
}

impl Api {
    /// `None` on a Windows that lacks the call, or what a [`Policy`] says by it.
    fn find() -> Option<Self> {
        // SAFETY: the name is a literal.
        let library = unsafe {
            LoadLibraryExW(
                w!("processmodel.dll"),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if library.is_null() {
            return None;
        }
        // SAFETY: the names are literals, each export has the type it is given
        // here, and the library is never freed.
        let (create, close, query_support) = unsafe {
            let create = GetProcAddress(library, s!("CreateProcessSecurityEnvironment"))?;
            let close = GetProcAddress(library, s!("CloseProcessSecurityEnvironment"))?;
            let query = GetProcAddress(library, s!("QueryProcessSecurityEnvironmentSupport"))?;
            (
                transmute::<unsafe extern "system" fn() -> isize, Create>(create),
                transmute::<unsafe extern "system" fn() -> isize, Close>(close),
                transmute::<unsafe extern "system" fn() -> isize, QuerySupport>(query),
            )
        };
        let mut supported = 0;
        // SAFETY: the pointer is to a local.
        let answered = unsafe { query_support(&raw mut supported) } >= 0;
        (answered && supported & NEEDED == NEEDED).then_some(Self { create, close })
    }
}

/// A policy in force for every program created under it, until dropped.
pub(super) struct Environment {
    handle: HANDLE,
    close: Close,
}

impl Environment {
    pub(super) fn new(policy: &Policy) -> Result<Self, LaunchFailure> {
        static API: LazyLock<Option<Api>> = LazyLock::new(Api::find);
        let Some(api) = &*API else {
            return Err(LaunchFailure::Unavailable(UnavailableFailure::Unsupported(
                UnsupportedConfinement::PathSandboxMissing,
            )));
        };
        let bytes = policy.encode();
        let length = u32::try_from(bytes.len()).expect("a policy is under four gibibytes");
        let mut handle = null_mut();
        // SAFETY: `bytes` is `length` long and outlives the call; `handle` is a local.
        let made = unsafe { (api.create)(bytes.as_ptr().cast(), length, 0, &raw mut handle) };
        if made < 0 {
            return Err(LaunchFailure::Prepare(PrepareFailure {
                step: PrepareStep::SecurityEnvironment,
                cause: PrepareCause::Hresult(made),
            }));
        }
        Ok(Self {
            handle,
            close: api.close,
        })
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        // SAFETY: `new` made the handle, and nothing closes it but this.
        unsafe { (self.close)(self.handle) }
    }
}

// SAFETY: the handle belongs to the process, not to a thread.
unsafe impl Send for Environment {}

impl Confinement for Environment {
    fn environment(&self) -> &HANDLE {
        &self.handle
    }
}
