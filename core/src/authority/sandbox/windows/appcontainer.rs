// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `appcontainer_runner.rs` and `wxc_common/string_util.rs` of
// github.com/microsoft/mxc @ 0e7c3dd, adapted to `windows-sys`; each ported
// unit carries an `after mxc` breadcrumb naming its upstream counterpart.

//! `AppContainer` profile lifecycle and `LowBox` spawn capabilities.
//!
//! One profile per distinct fs projection a shell session confines. `session`
//! owns the keying, naming and lifetime; this module mints the profile and
//! derives every SID a confined spawn's `SECURITY_CAPABILITIES` names.
//!
//! The profile SID keys the `AppContainer` itself — deny-by-default token, own
//! named-object namespace — and carries no filesystem reach of its own: that
//! rides per-`(path, kind)` capability SIDs, derived here by
//! [`OwnedCapabilitySid::from_capability_name`] from the names `dacl` mints and
//! stamps persistently. So a token's reach is exactly the capability set
//! `session` mints into it. Withholding the network capabilities is the whole
//! of `` net: `offline ``: an `AppContainer` holding neither `internetClient` nor
//! `privateNetworkClientServer` cannot open a socket.
//! No capability withholds the GPU: an `AppContainer` reaches Direct3D
//! regardless, so here `` gpu: `withheld `` changes nothing, and every grant
//! summary says so (`authority::sandbox::WITHHOLDS_GPU`).
//!
//! Upstream can opt a child out of `ALL APPLICATION PACKAGES` grants (LPAC)
//! and disable Win32k syscalls; we do neither. Both assume a known, packaged,
//! headless binary, and our children are arbitrary host tools that read
//! package-readable system paths and touch window-station API incidentally.

use crate::fact::{PrepareCause, PrepareFailure, PrepareStep, PrepareSubject};
use crate::process::launch::ContainerToken;
use std::io;
use std::ptr;
use std::sync::Arc;

use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    DeriveCapabilitySidsFromName, FreeSid, PSID, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
};
use windows_sys::Win32::System::SystemServices::SE_GROUP_ENABLED;

use super::local::Local;

/// `HRESULT_FROM_WIN32` from `winerror.h`, which `windows-sys` cannot
/// generate because it is a header-only macro. Every input here is a genuine
/// Win32 error code, so the full macro's "already an HRESULT" branch is absent.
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

/// Owned `PSID` from `CreateAppContainerProfile` or
/// `DeriveAppContainerSidFromAppContainerName`, whose documented release is
/// `FreeSid` — not the `LocalFree` the capability SIDs below take.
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
            // SAFETY: `FreeSid` is the release call for both producers.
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
    /// Register the profile named `name`, or adopt one a crashed prior
    /// session left behind by deriving its SID from the name. `name` must be
    /// a valid `AppContainer` profile name — non-empty, at most 64 UTF-16
    /// code units — which `session` mints from the shell session id.
    pub(crate) fn create_or_reuse(name: &str) -> Result<Self, PrepareFailure> {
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

        if hr == hresult_from_win32(ERROR_ALREADY_EXISTS) {
            // A crashed prior session left this registered. Deriving the SID
            // from the name adopts it, rather than blocking every future
            // session that picks the same name.
            let mut derived: PSID = ptr::null_mut();
            // SAFETY: `name_wide` outlives the call; `derived` is a valid
            // out-param.
            let hr2 = unsafe {
                DeriveAppContainerSidFromAppContainerName(name_wide.as_ptr(), &raw mut derived)
            };
            if hr2 < 0 {
                return Err(PrepareFailure {
                    step: PrepareStep::AppContainerProfileDeriveSid,
                    subject: PrepareSubject::Capability(name.to_owned()),
                    cause: PrepareCause::Hresult(hr2),
                });
            }
            sid = derived;
        } else if hr < 0 {
            return Err(PrepareFailure {
                step: PrepareStep::AppContainerProfileCreate,
                subject: PrepareSubject::Capability(name.to_owned()),
                cause: PrepareCause::Hresult(hr),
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

    /// The SID in `S-1-15-2-…` string form. No ACE names it; fs reach lives on
    /// the capability SIDs below. This is the profile's identity witness: the
    /// tests read it to show that a name and its SID determine each other
    /// across delete and re-create.
    #[allow(
        dead_code,
        reason = "the profile SID's string form has no caller left in the lib now that stamps target capability SIDs; the round-trip test reads it, and it is the natural spelling of a profile's identity should one be needed again"
    )]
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
/// Delete a registered profile by name alone — `dacl`'s boot sweep reclaiming
/// a crashed session's ledgered names, with no live `AppContainerProfile` to
/// hand. The ledger is written before the OS-level create, so a recorded name
/// may never have been registered; that caller swallows the error rather than
/// this one guessing which HRESULT means "never there".
pub(crate) fn delete_profile_by_name(name: &str) -> Result<(), DeleteProfileFailure> {
    let name_wide = to_wide(name);
    // SAFETY: `name_wide` is null-terminated and outlives the call.
    let hr = unsafe { DeleteAppContainerProfile(name_wide.as_ptr()) };
    if hr < 0 {
        return Err(DeleteProfileFailure(hr));
    }
    Ok(())
}

// after mxc appcontainer_runner.rs::OwnedCapabilitySid
/// Owned capability `PSID`: `DeriveCapabilitySidsFromName` `LocalAlloc`s its
/// SIDs, so this one takes `LocalFree`, not the `FreeSid` above.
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
    /// Derive the capability SID for `name` — a well-known Windows capability
    /// like `internetClient`, or one of `dacl`'s path-derived `ral.fs.…` names
    /// — freeing what else the call returns: the group SIDs, and any capability
    /// SIDs past the first (a name may map to several; we keep the first).
    /// Derivation is a pure function of the name, so the same grant resolves to
    /// the same SID in every session, which is what lets a stamp outlive the
    /// session that paid for it.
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

// SAFETY: process-global OS allocations, immutable and freed only on drop.
unsafe impl Send for CapabilitySids {}
// SAFETY: process-global OS allocations, immutable and freed only on drop.
unsafe impl Sync for CapabilitySids {}

impl CapabilitySids {
    // after mxc appcontainer_runner.rs::AppContainerScriptRunner::spawn_suspended
    /// The network capabilities.
    /// Upstream warns and carries on when a derivation fails; we fail the
    /// build — both names are well known on every supported Windows, so a
    /// failure is real, and under-granting a requested capability silently is
    /// worse than not spawning.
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
