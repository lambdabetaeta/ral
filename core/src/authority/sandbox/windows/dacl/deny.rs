//! `AppContainer` allow ACEs match capability SIDs; deny ACEs do not
//! (Forshaw, *Windows Security Internals*, ch. 7). After carving allowances,
//! check the live exclusion tree per launch: package grants and hard links
//! can still give the token access.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS, LUID};
use windows_sys::Win32::Security::Authorization::{
    AUTHZ_ACCESS_REPLY, AUTHZ_ACCESS_REQUEST, AUTHZ_CLIENT_CONTEXT_HANDLE,
    AUTHZ_RESOURCE_MANAGER_HANDLE, AUTHZ_RM_FLAG_NO_AUDIT, AuthzAccessCheck, AuthzFreeContext,
    AuthzFreeResourceManager, AuthzInitializeContextFromToken, AuthzInitializeResourceManager,
    AuthzSetAppContainerInformation, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSID, SID_AND_ATTRIBUTES, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
    FILE_WRITE_EA, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::MAXIMUM_ALLOWED;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::super::local::Local;
use super::acl::{win32_err, win32_io};
use super::{DaclError, cancelled};
use crate::authority::policy::FsOp;
use crate::authority::sandbox::TOKEN;
use crate::fact::{AccessCheckOperation, DaclFailure, DaclOperation, OsFailure};
use crate::path::{Kind, LeafMode, Located, RealPath, shown};
use crate::process::cancel::Scope;

/// `AuthZ` context built from the parent's token with the child's package
/// and capability SIDs. Retaining the parent's integrity level conservatively
/// bounds access: the Low child can only lose rights in the mandatory check.
pub(crate) struct ContainerAccess {
    manager: AUTHZ_RESOURCE_MANAGER_HANDLE,
    client: AUTHZ_CLIENT_CONTEXT_HANDLE,
}

impl ContainerAccess {
    /// The context for a token carrying `package` and `capabilities`, the very
    /// pair `confine` hands to the spawn.
    pub(crate) fn of(
        package: PSID,
        capabilities: &[SID_AND_ATTRIBUTES],
    ) -> Result<Self, DaclError> {
        let mut manager = null_mut();
        // SAFETY: no callbacks and no name; `manager` is an out-param.
        if unsafe {
            AuthzInitializeResourceManager(
                AUTHZ_RM_FLAG_NO_AUDIT,
                None,
                None,
                None,
                null(),
                &raw mut manager,
            )
        } == 0
        {
            return Err(failed(AccessCheckOperation::InitializeResourceManager));
        }
        let mut access = Self {
            manager,
            client: null_mut(),
        };
        let mut token = null_mut();
        // SAFETY: the current-process pseudo-handle needs no closing; `token`
        // is an out-param whose handle we then own.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
            return Err(failed(AccessCheckOperation::OpenProcessToken));
        }
        // SAFETY: the call succeeded, so `token` is a fresh handle we own.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let count = u32::try_from(capabilities.len())
            .expect("a projection declares a handful of capability SIDs, not four billion");
        // SAFETY: `token` is live with TOKEN_QUERY and `manager` was initialised
        // above; `client` is an out-param, freed by `Drop` once set.
        if unsafe {
            AuthzInitializeContextFromToken(
                0,
                token.as_raw_handle(),
                access.manager,
                null(),
                LUID::default(),
                null(),
                &raw mut access.client,
            )
        } == 0
        {
            return Err(failed(AccessCheckOperation::InitializeContextFromToken));
        }
        // SAFETY: `package` and every capability SID are live for the call,
        // which copies them into the context.
        if unsafe {
            AuthzSetAppContainerInformation(access.client, package, count, capabilities.as_ptr())
        } == 0
        {
            return Err(failed(AccessCheckOperation::SetAppContainerInformation));
        }
        Ok(access)
    }

    /// Every right the token would be granted on the object `held`: owner,
    /// group, DACL and mandatory label, checked as the kernel checks them.
    fn granted(&self, held: &File, path: &Path) -> Result<u32, DaclError> {
        let mut sd = null_mut();
        // SAFETY: `held` is live with READ_CONTROL; the descriptor is ours on success.
        let rc = unsafe {
            GetSecurityInfo(
                held.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | GROUP_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | LABEL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &raw mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(win32_err(path, DaclOperation::GetSecurityInfo, rc));
        }
        // SAFETY: the successful query transferred the descriptor allocation.
        let sd = unsafe { Local::<c_void>::from_raw(sd) };
        let request = AUTHZ_ACCESS_REQUEST {
            DesiredAccess: MAXIMUM_ALLOWED,
            ..AUTHZ_ACCESS_REQUEST::default()
        };
        let (mut granted, mut error) = (0u32, 0u32);
        let mut reply = AUTHZ_ACCESS_REPLY {
            ResultListLength: 1,
            GrantedAccessMask: &raw mut granted,
            SaclEvaluationResults: null_mut(),
            Error: &raw mut error,
        };
        // SAFETY: the context and descriptor are live, and the reply points at
        // one granted mask and one error slot, matching `ResultListLength`.
        if unsafe {
            AuthzAccessCheck(
                0,
                self.client,
                &raw const request,
                null_mut(),
                sd.as_ptr(),
                null(),
                0,
                &raw mut reply,
                null_mut(),
            )
        } == 0
        {
            return Err(failed(AccessCheckOperation::Check));
        }
        match error {
            ERROR_SUCCESS => Ok(granted),
            ERROR_ACCESS_DENIED => Ok(0),
            rc => Err(win32_err(path, DaclOperation::AccessCheck, rc)),
        }
    }
}

impl Drop for ContainerAccess {
    fn drop(&mut self) {
        // SAFETY: each handle is null or one this value initialised and alone owns.
        unsafe {
            if !self.client.is_null() {
                AuthzFreeContext(self.client);
            }
            AuthzFreeResourceManager(self.manager);
        }
    }
}

/// The rights that change an object or what a directory holds.
const WRITING: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER;

/// Refuse any access right that `from` takes away (all, or those in
/// [`WRITING`]) on an existing excluded object or descendant.
/// Check reparse points without following them. Classify entries from held
/// handles, not listing metadata. Refuse the launch if a directory cannot be
/// listed or an object cannot be reopened by handle for `READ_CONTROL`.
pub(crate) fn ensure_unreachable(
    denied: &RealPath,
    from: FsOp,
    access: &ContainerAccess,
    cancel: &Scope,
) -> Result<(), DaclError> {
    // Gone since it was listed: nothing to reach.
    let check = |held: io::Result<File>, at: &RealPath| match held {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok::<_, DaclError>(()),
        held => {
            let held = held.map_err(|e| walk_error(at.as_path(), &e))?;
            let taken = match from {
                FsOp::Read => u32::MAX,
                FsOp::Write => WRITING,
            };
            match access.granted(&held, at.as_path())? & taken {
                0 => Ok(()),
                _ => Err(DaclFailure::Reachable {
                    denied: shown(denied.as_path()),
                    at: shown(at.as_path()),
                    from,
                }
                .into()),
            }
        }
    };
    let mut pending = Vec::new();
    match denied
        .open_nofollow(&TOKEN)
        .map(|held| held.map(Located::into_dir))
    {
        Ok(Some(Ok(dir))) => pending.push(dir),
        Ok(Some(Err(file))) => check(file.reopen(READ_CONTROL), file.real())?,
        Ok(None) => {}
        Err(e) => return Err(walk_error(denied.as_path(), &e)),
    }
    while let Some(dir) = pending.pop() {
        cancelled(cancel)?;
        check(dir.reopen(READ_CONTROL), dir.real())?;
        if dir.stat().reparse_tag.is_some() {
            continue;
        }
        let listing = dir
            .read_dir()
            .map_err(|e| walk_error(dir.real().as_path(), &e))?;
        for entry in listing {
            let at = entry.real();
            let kind = match entry.stat() {
                Ok(seen) => seen.stat.kind,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(walk_error(at.as_path(), e)),
            };
            if kind == Kind::Dir {
                match dir.open_dir(entry.name()) {
                    Ok(child) => pending.push(child),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(walk_error(at.as_path(), &e)),
                }
            } else {
                match dir.locate(entry.name(), LeafMode::NoFollow) {
                    Ok(held) => match held.into_dir() {
                        Ok(child) => pending.push(child),
                        Err(file) => check(file.reopen(READ_CONTROL), &at)?,
                    },
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(walk_error(at.as_path(), &e)),
                }
            }
        }
    }
    Ok(())
}

/// The last OS error, met in `operation`.
fn failed(operation: AccessCheckOperation) -> DaclError {
    let cause = OsFailure::from(&io::Error::last_os_error());
    DaclFailure::AccessCheck { operation, cause }.into()
}

fn walk_error(path: &Path, error: &io::Error) -> DaclError {
    win32_io(path, DaclOperation::WalkExclusion, error)
}
