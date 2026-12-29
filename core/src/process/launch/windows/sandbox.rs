//! `CreateProcessSecurityEnvironment`, Windows 11's sandbox by path. No import
//! library names it: it is found by name, and called here alone. Its shape is
//! that of microsoft/mxc's `secenv.rs` (MIT).

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::transmute;
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle};
use std::ptr::null_mut;
use std::sync::LazyLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Threading::OpenProcessToken;
use windows_sys::core::{HRESULT, s, w};

use super::{invalid, prepare_io};
use crate::error::Error;
use crate::fact::{
    LaunchFailure, PrepareCause, PrepareFailure, PrepareInvalid, PrepareStep, UnavailableFailure,
    UnsupportedConfinement,
};
use crate::path::{Dir, Installing};

type Create = unsafe extern "system" fn(*const c_void, u32, u32, *mut HANDLE) -> HRESULT;
type Close = unsafe extern "system" fn(HANDLE);
type QuerySupport = unsafe extern "system" fn(*mut u64) -> HRESULT;

/// That a policy may deny a path.
const DENIAL: u64 = 0x1;

struct Api {
    create: Create,
    close: Close,
}

impl Api {
    /// `None` on a Windows that lacks the call, or denies no path by it.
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
        (answered && supported & DENIAL != 0).then_some(Self { create, close })
    }
}

/// A folder and one thing in it, or the folder alone. While this lives, neither
/// they nor the folders above can be moved or deleted.
pub(crate) type Pin = (Dir<Installing>, Option<File>);

/// A list of paths in force for every program created under it, and what must
/// stay where the list names it.
pub(crate) struct PathSandbox {
    environment: HANDLE,
    close: Close,
    _pins: Vec<Pin>,
}

impl PathSandbox {
    /// `list` is the `FlatBuffer` that Windows takes.
    pub(crate) fn new(list: &[u8], pins: Vec<Pin>) -> Result<Self, LaunchFailure> {
        static API: LazyLock<Option<Api>> = LazyLock::new(Api::find);
        let Some(api) = &*API else {
            return Err(LaunchFailure::Unavailable(UnavailableFailure::Unsupported(
                UnsupportedConfinement::PathSandboxMissing,
            )));
        };
        let length = u32::try_from(list.len()).expect("a list is under four gibibytes");
        let mut environment = null_mut();
        // SAFETY: `list` is `length` long and outlives the call; `environment` is a local.
        let made = unsafe { (api.create)(list.as_ptr().cast(), length, 0, &raw mut environment) };
        if made < 0 {
            return Err(LaunchFailure::Prepare(PrepareFailure {
                step: PrepareStep::SecurityEnvironment,
                cause: PrepareCause::Hresult(made),
            }));
        }
        Ok(Self {
            environment,
            close: api.close,
            _pins: pins,
        })
    }

    pub(in crate::process) fn environment(&self) -> &HANDLE {
        &self.environment
    }
}

/// Whether `process` is in a sandbox of Windows', of ral's making or another's.
///
/// # Errors
/// Its token cannot be read.
pub fn in_sandbox(process: BorrowedHandle<'_>) -> io::Result<bool> {
    let (mut token, mut inside, mut length) = (null_mut(), 0u32, 0);
    // SAFETY: `process` is open and `token` a local; a fresh token is then owned here,
    // and the class answers one `u32`.
    let asked = unsafe {
        OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &raw mut token) != 0 && {
            let token = OwnedHandle::from_raw_handle(token);
            GetTokenInformation(
                token.as_raw_handle(),
                TokenIsAppContainer,
                (&raw mut inside).cast(),
                4,
                &raw mut length,
            ) != 0
        }
    };
    if asked {
        Ok(inside != 0)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// That Windows made `process` in a sandbox. Nothing documents what a later
/// Windows does with the attribute, so what became of it is looked at.
pub(super) fn ensure_inside(process: BorrowedHandle<'_>) -> Result<(), Error> {
    let step = PrepareStep::SecurityEnvironment;
    match in_sandbox(process) {
        Ok(true) => Ok(()),
        Ok(false) => Err(invalid(step, PrepareInvalid::Unconfined)),
        Err(error) => Err(prepare_io(step, &error)),
    }
}

impl Drop for PathSandbox {
    fn drop(&mut self) {
        // SAFETY: `new` made the handle, and nothing closes it but this.
        unsafe { (self.close)(self.environment) }
    }
}

// SAFETY: the handle belongs to the process, not to a thread.
unsafe impl Send for PathSandbox {}
