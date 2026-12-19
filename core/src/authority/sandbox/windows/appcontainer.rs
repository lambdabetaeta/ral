// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `appcontainer_runner.rs` and `wxc_common/string_util.rs` of
// github.com/microsoft/mxc @ 0e7c3dd, adapted to `windows-sys`; each ported
// unit carries an `after mxc` breadcrumb naming its upstream counterpart.

//! `AppContainer` profiles and `LowBox` spawn capabilities. The profile SID
//! selects the named-object namespace; filesystem grants use per-path,
//! per-kind capability SIDs.
//!
//! Offline tokens omit `internetClient` and `privateNetworkClientServer` to
//! block network access. GPU withholding is unavailable: `AppContainer` can
//! still reach Direct3D.
//! Launches retain `ALL APPLICATION PACKAGES` access and Win32k syscalls.

use crate::fact::{PrepareCause, PrepareFailure, PrepareInvalid, PrepareStep, PrepareSubject};
use crate::process::launch::ContainerToken;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, FILETIME, HANDLE,
};
use windows_sys::Win32::NetworkManagement::WindowsFirewall::{
    INET_FIREWALL_APP_CONTAINER, NetworkIsolationEnumAppContainers,
    NetworkIsolationFreeAppContainers,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};
use windows_sys::Win32::Security::{
    DeriveCapabilitySidsFromName, EqualSid, FreeSid, PSID, SECURITY_CAPABILITIES,
    SID_AND_ATTRIBUTES, TOKEN_USER,
};
use windows_sys::Win32::System::SystemServices::SE_GROUP_ENABLED;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::local::Local;

/// `HRESULT_FROM_WIN32` for inputs already known to be Win32 error codes.
const fn hresult_from_win32(code: u32) -> i32 {
    ((code & 0x0000_FFFF) | (0x7 << 16) | 0x8000_0000).cast_signed()
}

#[derive(Debug)]
pub(crate) enum AppContainerError {
    Io(io::Error),
    NoCapabilitySid(String),
}

impl AppContainerError {
    pub(super) fn cause(&self) -> crate::fact::PrepareCause {
        match self {
            Self::Io(e) => crate::fact::PrepareCause::Io(Box::new(crate::io::failure(e))),
            Self::NoCapabilitySid(name) => crate::fact::PrepareCause::Invalid(
                crate::fact::PrepareInvalid::NoCapabilitySid(name.clone()),
            ),
        }
    }
}
impl From<io::Error> for AppContainerError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl std::fmt::Display for AppContainerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.cause().describe())
    }
}
impl std::error::Error for AppContainerError {}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copy a null-terminated UTF-16 string out of OS memory the caller frees.
///
/// # Safety
/// `ptr` must point at a null-terminated UTF-16 string.
unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    let mut len = 0usize;
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

// after mxc wxc_common/string_util.rs::sid_to_string
/// Render a `PSID` in `S-1-…` form, freeing the OS-allocated output string.
fn sid_to_string(sid: PSID) -> Result<String, AppContainerError> {
    let mut out: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` is valid for the call; `out` is a valid out-param.
    let ok = unsafe { ConvertSidToStringSidW(sid, &raw mut out) };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: ConvertSidToStringSidW transferred the terminated string.
    let out = unsafe { Local::from_raw(out) };
    Ok(unsafe { wide_ptr_to_string(out.as_ptr()) })
}

/// Profile SID from `CreateAppContainerProfile`, released by `FreeSid`.
pub(crate) struct OwnedContainerSid(PSID);

// SAFETY: process-global OS allocation, immutable and freed only on drop.
unsafe impl Send for OwnedContainerSid {}
// SAFETY: process-global OS allocation, immutable and freed only on drop.
unsafe impl Sync for OwnedContainerSid {}

impl OwnedContainerSid {
    pub(crate) fn sid(&self) -> PSID {
        self.0
    }
}

impl Drop for OwnedContainerSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `CreateAppContainerProfile` transferred the SID.
            unsafe {
                FreeSid(self.0);
            }
        }
    }
}

/// A registered `AppContainer` profile: live from its projection's first
/// enforceable command to session end.
pub(crate) struct AppContainerProfile {
    name: String,
    sid: Arc<OwnedContainerSid>,
}

impl AppContainerProfile {
    // after mxc appcontainer_runner.rs::AppContainerScriptRunner::create_app_container_sid
    /// Register a fresh profile under a name minted by `session`.
    pub(crate) fn create(name: &str) -> Result<Self, PrepareFailure> {
        let name_wide = to_wide(name);
        let display_wide = to_wide("ral sandboxed command");
        let desc_wide =
            to_wide("AppContainer profile for one fs projection of a ral shell session");

        let mut sid: PSID = ptr::null_mut();
        // SAFETY: the wide strings are null-terminated and outlive the call;
        // `sid` is a valid out-param. The null capability list is deliberate
        // — capabilities are per-spawn, never baked into the profile.
        let hr = unsafe {
            CreateAppContainerProfile(
                name_wide.as_ptr(),
                display_wide.as_ptr(),
                desc_wide.as_ptr(),
                ptr::null(),
                0,
                &raw mut sid,
            )
        };

        if hr < 0 {
            return Err(PrepareFailure {
                step: PrepareStep::AppContainerProfileCreate,
                subject: PrepareSubject::Capability(name.to_owned()),
                cause: if hr == hresult_from_win32(ERROR_ALREADY_EXISTS) {
                    PrepareCause::Invalid(PrepareInvalid::ProfileExists)
                } else {
                    PrepareCause::Hresult(hr)
                },
            });
        }

        Ok(Self {
            name: name.to_string(),
            sid: Arc::new(OwnedContainerSid(sid)),
        })
    }

    /// Retain the SID independently of the profile registration.
    pub(crate) fn sid(&self) -> Arc<OwnedContainerSid> {
        Arc::clone(&self.sid)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The profile SID in `S-1-15-2-…` form; filesystem stamps use capability SIDs.
    #[cfg(test)]
    pub(crate) fn sid_string(&self) -> Result<String, AppContainerError> {
        sid_to_string(self.sid.sid())
    }

    // after mxc appcontainer_runner.rs::delete_app_container_profile
    /// Delete the registration; staged launches retain their SID allocation.
    pub(crate) fn delete(self) -> Result<(), DeleteProfileFailure> {
        delete_profile_by_name(&self.name)
    }
}

#[derive(Debug)]
pub(crate) struct DeleteProfileFailure(i32);

impl std::fmt::Display for DeleteProfileFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "DeleteAppContainerProfile failed: hresult=0x{:08X}",
            self.0.cast_unsigned()
        )
    }
}
impl std::error::Error for DeleteProfileFailure {}

// after mxc appcontainer_runner.rs::delete_app_container_profile
/// Delete a profile by name. Boot recovery passes only enumerated names.
pub(super) fn delete_profile_by_name(name: &str) -> Result<(), DeleteProfileFailure> {
    let name_wide = to_wide(name);
    // SAFETY: `name_wide` is null-terminated and outlives the call.
    let hr = unsafe { DeleteAppContainerProfile(name_wide.as_ptr()) };
    if hr < 0 {
        return Err(DeleteProfileFailure(hr));
    }
    Ok(())
}

/// The current process's PID and creation FILETIME.
pub(super) fn creator() -> io::Result<(u32, u64)> {
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle needing no close.
    let handle = unsafe { GetCurrentProcess() };
    Ok((std::process::id(), creation_time(handle)?))
}

/// Uncertain liveness, including an exited process whose handle is still
/// held, defers deletion until a later boot.
pub(super) fn alive(pid: u32, started: u64) -> bool {
    // SAFETY: Windows validates `pid`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return io::Error::last_os_error().raw_os_error()
            != Some(ERROR_INVALID_PARAMETER.cast_signed());
    }
    // SAFETY: `OpenProcess` returned a fresh, non-null handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    !matches!(creation_time(handle.as_raw_handle()), Ok(live) if live != started)
}

fn creation_time(handle: HANDLE) -> io::Result<u64> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: callers hold a valid process handle; the out-params are stack locals.
    let ok = unsafe {
        GetProcessTimes(
            handle,
            &raw mut creation,
            &raw mut exit,
            &raw mut kernel,
            &raw mut user,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

/// Copy the names of registered profiles belonging to the process's token user.
pub(super) fn registered_profiles() -> Result<Vec<String>, AppContainerError> {
    struct AppContainerList(ptr::NonNull<INET_FIREWALL_APP_CONTAINER>);

    impl Drop for AppContainerList {
        fn drop(&mut self) {
            // SAFETY: the guard owns the non-null result of a successful enumeration.
            unsafe { NetworkIsolationFreeAppContainers(self.0.as_ptr()) };
        }
    }

    let user = crate::path::current_process_owner()?;
    // SAFETY: `user` holds an aligned TOKEN_USER and keeps its SID alive.
    let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut count = 0;
    let mut list = ptr::null_mut();
    // SAFETY: both out-params are stack locals of the required types.
    let rc = unsafe { NetworkIsolationEnumAppContainers(0, &raw mut count, &raw mut list) };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc.cast_signed()).into());
    }
    let list = ptr::NonNull::new(list).map(AppContainerList);
    if count == 0 {
        return Ok(Vec::new());
    }
    let list = list.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "NetworkIsolationEnumAppContainers returned {count} entries with a null buffer"
            ),
        )
    })?;
    let count = count as usize;
    if count > isize::MAX as usize / size_of::<INET_FIREWALL_APP_CONTAINER>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "NetworkIsolationEnumAppContainers returned {count} entries, exceeding Rust's slice size limit"
            ),
        )
        .into());
    }
    // SAFETY: Win32 supplies `count` initialized, aligned entries in the buffer
    // owned by `list`, and their total size fits within `isize::MAX` bytes.
    let entries = unsafe { std::slice::from_raw_parts(list.0.as_ptr(), count) };
    Ok(entries
        .iter()
        .filter_map(|entry| {
            if entry.userSid.is_null() || entry.appContainerName.is_null() {
                return None;
            }
            // SAFETY: both SIDs and the terminated name stay live until
            // their respective buffers are freed, after collection.
            unsafe {
                (EqualSid(user_sid, entry.userSid.cast()) != 0)
                    .then(|| wide_ptr_to_string(entry.appContainerName))
            }
        })
        .collect())
}

// after mxc appcontainer_runner.rs::OwnedCapabilitySid
/// Capability SID allocated by `DeriveCapabilitySidsFromName` and released
/// by `LocalFree`.
pub(crate) struct OwnedCapabilitySid(Local<std::ffi::c_void>);

// SAFETY: process-global OS allocation, immutable and freed only on drop.
#[allow(
    clippy::non_send_fields_in_send_ty,
    reason = "the SID is immutable OS allocation with no thread affinity"
)]
unsafe impl Send for OwnedCapabilitySid {}
// SAFETY: process-global OS allocation, immutable and freed only on drop.
unsafe impl Sync for OwnedCapabilitySid {}

impl OwnedCapabilitySid {
    /// Retain the first capability SID and free the other returned SIDs.
    /// Derivation is stable by name across sessions, including for stamped grants.
    pub(crate) fn from_capability_name(name: &str) -> Result<Self, AppContainerError> {
        let wide_name = to_wide(name);

        let mut capability_sids: *mut PSID = ptr::null_mut();
        let mut capability_sid_count: u32 = 0;
        let mut group_sids: *mut PSID = ptr::null_mut();
        let mut group_sid_count: u32 = 0;

        // SAFETY: on success the call writes `LocalAlloc`'d SID arrays and
        // their counts; we read only within the counts and free every
        // returned pointer and array exactly once.
        unsafe {
            let ok = DeriveCapabilitySidsFromName(
                wide_name.as_ptr(),
                &raw mut group_sids,
                &raw mut group_sid_count,
                &raw mut capability_sids,
                &raw mut capability_sid_count,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error().into());
            }

            let group_sids = Local::from_raw(group_sids);
            for i in 0..group_sid_count {
                drop(Local::from_raw(*group_sids.as_ptr().add(i as usize)));
            }
            let capability_sids = Local::from_raw(capability_sids);

            if capability_sid_count == 0 {
                return Err(AppContainerError::NoCapabilitySid(name.to_owned()));
            }

            let result_sid = Local::from_raw(*capability_sids.as_ptr());
            for i in 1..capability_sid_count {
                drop(Local::from_raw(*capability_sids.as_ptr().add(i as usize)));
            }

            Ok(Self(result_sid))
        }
    }

    /// The capability's `PSID`, valid only while `self` lives — a
    /// `SID_AND_ATTRIBUTES` built from it must not outlive the owner.
    pub(crate) fn sid(&self) -> PSID {
        self.0.as_ptr()
    }

    /// The SID in `S-1-15-3-…` string form: the spelling `dacl` writes into an
    /// ACE.
    pub(crate) fn sid_string(&self) -> Result<String, AppContainerError> {
        sid_to_string(self.0.as_ptr())
    }
}

/// The well-known Windows capability names that permit outbound sockets.
const NETWORK_CAPABILITIES: [&str; 2] = ["internetClient", "privateNetworkClientServer"];

/// Owned network capabilities, shared by the session and its staged launches.
pub(crate) struct CapabilitySids(Vec<OwnedCapabilitySid>);

impl CapabilitySids {
    // after mxc appcontainer_runner.rs::AppContainerScriptRunner::spawn_suspended
    /// Require both network capability SIDs for an online launch.
    pub(crate) fn build() -> Result<Self, AppContainerError> {
        NETWORK_CAPABILITIES
            .into_iter()
            .map(OwnedCapabilitySid::from_capability_name)
            .collect::<Result<_, AppContainerError>>()
            .map(Self)
    }

    pub(crate) fn sids(&self) -> impl Iterator<Item = PSID> + '_ {
        self.0.iter().map(OwnedCapabilitySid::sid)
    }
}

/// Entries borrow the owners, which must outlive their use by Windows.
pub(super) fn capability_entries(
    filesystem: &[Arc<OwnedCapabilitySid>],
    network: Option<&CapabilitySids>,
) -> Vec<SID_AND_ATTRIBUTES> {
    network
        .into_iter()
        .flat_map(CapabilitySids::sids)
        .chain(filesystem.iter().map(|sid| sid.sid()))
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: SE_GROUP_ENABLED as u32,
        })
        .collect()
}

/// A confined spawn's `SECURITY_CAPABILITIES`, as `session::confine` mints
/// them: the SID owners, and the entries that borrow them.
pub(crate) struct SecurityCapabilitiesAttr {
    app_container_sid: Arc<OwnedContainerSid>,
    /// Points into the SIDs held below, which never move.
    entries: Vec<SID_AND_ATTRIBUTES>,
    _filesystem: Vec<Arc<OwnedCapabilitySid>>,
    _network: Option<Arc<CapabilitySids>>,
}

// SAFETY: `entries` points only into SIDs owned by `self`: process-global OS
// allocations, immutable and freed only on drop.
#[allow(
    clippy::non_send_fields_in_send_ty,
    reason = "the pointers in `entries` target SIDs `self` owns; none has thread affinity"
)]
unsafe impl Send for SecurityCapabilitiesAttr {}

impl SecurityCapabilitiesAttr {
    pub(crate) fn new(
        app_container_sid: Arc<OwnedContainerSid>,
        filesystem: Vec<Arc<OwnedCapabilitySid>>,
        network: Option<Arc<CapabilitySids>>,
    ) -> Self {
        Self {
            entries: capability_entries(&filesystem, network.as_deref()),
            app_container_sid,
            _filesystem: filesystem,
            _network: network,
        }
    }

    #[cfg(test)]
    pub(crate) fn network_capability_count(&self) -> usize {
        let Self {
            _network: network, ..
        } = self;
        network.as_ref().map_or(0, |caps| caps.sids().count())
    }
}

impl ContainerToken for SecurityCapabilitiesAttr {
    fn capabilities(&self) -> SECURITY_CAPABILITIES {
        SECURITY_CAPABILITIES {
            AppContainerSid: self.app_container_sid.sid(),
            Capabilities: self.entries.as_ptr().cast_mut(),
            CapabilityCount: u32::try_from(self.entries.len())
                .expect("a projection declares a handful of capability SIDs, not four billion"),
            Reserved: 0,
        }
    }
}

#[cfg(test)]
mod tests;
