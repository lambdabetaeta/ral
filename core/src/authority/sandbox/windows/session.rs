//! Session-scoped `AppContainer` confinement. Sorted, deduplicated filesystem
//! projections key separate named-object namespaces. Each launch gets its own
//! capability SIDs, keyed by canonical path and grant kind.
//!
//! [`confine`] carves nested exclusions, rejects exclusions at or above a
//! remaining allowance, and checks the resulting token against the live tree.
//! Capability ACEs persist after [`teardown`]; they apply only to tokens that
//! hold the capability and still require access in the user/group pass.
//! A running child retains the authority of the token it started with.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use crate::authority::policy::FsAllow;
use crate::authority::sandbox::SandboxProjection;
use crate::authority::sandbox::carve;
use crate::authority::sandbox::launch::refused;
use crate::error::Error;
use crate::fact::{
    LaunchFailure, PrepareFailure, PrepareStep, PrepareSubject, UnavailableFailure,
    UnsupportedConfinement,
};
use crate::path::{Installing, Located, RealPath, Walked, shown};
use crate::process::Unstarted;
use crate::process::cancel::Scope;
use crate::sync::LockExt as _;

use super::appcontainer::{
    AppContainerError, AppContainerProfile, CapabilitySids, OwnedCapabilitySid, OwnedContainerSid,
    SecurityCapabilitiesAttr,
};
use super::dacl::{self, DaclError, DaclManager, FrozenPin, GrantKind};

/// Filesystem projection key for the profile's named-object namespace.
/// Filesystem and network capabilities are selected per launch.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProjectionKey {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
    deny: Vec<PathBuf>,
}

/// Session DACL guard, projection profiles, and ensured capabilities.
struct SessionSandbox {
    dacl: DaclManager,
    network_caps: Option<Arc<CapabilitySids>>,
    /// Cache verified stamps by capability name. A hit does not stamp a
    /// replacement object at the same path.
    fs_cap_sids: HashMap<String, Arc<OwnedCapabilitySid>>,
    projections: HashMap<ProjectionKey, AppContainerProfile>,
    next_profile_index: u32,
}

fn cell() -> &'static Mutex<Option<SessionSandbox>> {
    static SESSION: LazyLock<Mutex<Option<SessionSandbox>>> = LazyLock::new(|| Mutex::new(None));
    &SESSION
}

impl SessionSandbox {
    fn create() -> Result<Self, Unstarted> {
        let dacl = DaclManager::new()?;
        Ok(Self {
            dacl,
            network_caps: None,
            fs_cap_sids: HashMap::new(),
            projections: HashMap::new(),
            next_profile_index: 0,
        })
    }

    /// Reuse the profile for `key`. On creation, consume the index and record
    /// the name first so retries use fresh names and recovery can find the profile.
    fn profile_sid(&mut self, key: ProjectionKey) -> Result<Arc<OwnedContainerSid>, Unstarted> {
        let vacant = match self.projections.entry(key) {
            Entry::Occupied(known) => return Ok(known.get().sid()),
            Entry::Vacant(vacant) => vacant,
        };
        let index = self.next_profile_index;
        self.next_profile_index += 1;
        let name = profile_name(index);
        self.dacl.record_profile(&name)?;
        let profile = AppContainerProfile::create_or_reuse(&name)
            .map_err(|e| refused(LaunchFailure::Prepare(e)))?;
        Ok(vacant.insert(profile).sid())
    }
}

/// Cache the SIDs for online launches. Offline launches omit both capabilities.
fn ensure_network_caps(
    slot: &mut Option<Arc<CapabilitySids>>,
) -> Result<Arc<CapabilitySids>, Error> {
    if slot.is_none() {
        let caps = CapabilitySids::build().map_err(|e| {
            prepare(
                PrepareStep::NetworkCapabilitySids,
                PrepareSubject::Child,
                &e,
            )
        })?;
        *slot = Some(Arc::new(caps));
    }
    Ok(Arc::clone(slot.as_ref().expect("network caps built above")))
}

/// Name the profile by PID and monotonic index. With PID reuse, creation
/// may adopt a registration left by a prior process.
fn profile_name(index: u32) -> String {
    format!("ral.sandbox.s{}.p{index}", std::process::id())
}

/// Prepare the profile SID and capability set at spawn time. Cancellation
/// before stamping stops the spawn. Verified persistent stamps can be reused.
///
/// `program_image` adds read and execute for the guard's resolved image to
/// this launch. Pinning rejects redirection. With `None` the image relies on
/// the read projection and ambient package access. Unrestricted filesystem
/// projections add no filesystem capabilities beyond the image grant.
///
/// Carve strictly nested exclusions to non-inheritable listing grants and
/// permitted existing entries. Reject an exclusion at or above an allowance
/// or image before minting capabilities. Check the final token against each
/// live exclusion at every launch, including ambient package access and
/// access through hard links.
#[allow(
    clippy::significant_drop_tightening,
    reason = "the session lock is deliberately held for the whole of `confine`: see the comment at the guard"
)]
pub(crate) fn confine(
    projection: &SandboxProjection,
    program_image: Option<&RealPath>,
    cancel: &Scope,
) -> Result<SecurityCapabilitiesAttr, Unstarted> {
    #[cfg(debug_assertions)]
    let t_confine = std::time::Instant::now();
    // Serialize profile creation, stamping and SID collection within the session.
    let mut guard = cell().lock_ignore_poison();
    if guard.is_none() {
        *guard = Some(SessionSandbox::create()?);
    }
    let sandbox = guard.as_mut().expect("session created above");

    // Empty when fs is `Unrestricted`: an AppContainer is deny-by-default, so
    // an unattenuated projection grants nothing but the image and rests on the
    // ambient ALL APPLICATION PACKAGES grants.
    let lists = projection.fs.lists().cloned().unwrap_or_default();
    let excluding = !lists.deny.is_empty();
    let (read, write) = (
        positions(&lists.read, excluding)?,
        positions(&lists.write, excluding)?,
    );
    // The followed position alone: carving never grants a link entry, and
    // `ensure_unreachable` would refuse a link's own.
    let denied: Vec<RealPath> = (lists.deny.iter())
        .map(|deny| deny.real.followed().real().clone())
        .collect();
    let readwrite: Vec<RealPath> = write.iter().map(|&p| p.clone()).collect();
    let readonly: Vec<RealPath> = (read.iter().filter(|p| !write.contains(p)))
        .map(|&p| p.clone())
        .collect();
    let exclusions: Vec<_> = lists.deny.iter().map(|d| &d.real).collect();
    let readwrite =
        carve::carve(&readwrite, &exclusions).map_err(|e| refused(LaunchFailure::Projection(e)))?;
    let mut readonly =
        carve::carve(&readonly, &exclusions).map_err(|e| refused(LaunchFailure::Projection(e)))?;
    readonly.whole.retain(|p| !readwrite.whole.contains(p));
    readonly.held.retain(|entry| {
        !readwrite.whole.contains(entry.real())
            && !readwrite.held.iter().any(|rw| rw.real() == entry.real())
    });
    if let Some(image) = program_image
        && !readwrite.whole.contains(image)
        && !readonly.whole.contains(image)
        && !readwrite
            .held
            .iter()
            .chain(&readonly.held)
            .any(|entry| entry.real() == image)
    {
        readonly.whole.push(image.clone());
    }
    let granted: Vec<&RealPath> = readwrite
        .whole
        .iter()
        .chain(&readonly.whole)
        .chain(
            readwrite
                .held
                .iter()
                .chain(&readonly.held)
                .map(Located::real),
        )
        .collect();
    refuse_deny_meeting_grant(&granted, &denied)?;
    let as_paths = |positions: &[&RealPath]| -> Vec<PathBuf> {
        positions
            .iter()
            .map(|p| p.as_path().to_path_buf())
            .collect()
    };
    let profile_sid = sandbox.profile_sid(ProjectionKey {
        read: as_paths(&read),
        write: as_paths(&write),
        deny: denied.iter().map(|p| p.as_path().to_path_buf()).collect(),
    })?;
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "sandbox-win",
        "confine: profile ensured in {:?} (read={} write={} deny={})",
        t_confine.elapsed(),
        read.len(),
        write.len(),
        lists.deny.len(),
    );
    let SessionSandbox {
        network_caps,
        fs_cap_sids,
        ..
    } = sandbox;
    let mut carved = readwrite.entries;
    carved.extend(readonly.entries);
    carved.sort_by(|a, b| a.real().cmp(b.real()));
    carved.dedup_by(|a, b| a.real() == b.real());

    // Pin before the memo so cached stamps cannot skip the redirect check.
    #[cfg(debug_assertions)]
    let (t_grants, known) = (std::time::Instant::now(), fs_cap_sids.len());
    let pins = |whole: &[RealPath], held: &[Located<Installing>], kind| {
        let mut pins = dacl::pin_all(whole, kind)?;
        pins.extend(
            held.iter()
                .map(|entry| FrozenPin::held(entry, kind))
                .collect::<Result<Vec<_>, _>>()?,
        );
        Ok::<_, dacl::DaclError>(pins)
    };
    let pinned = [
        (
            pins(&readwrite.whole, &readwrite.held, GrantKind::ReadWrite)?,
            GrantKind::ReadWrite,
        ),
        (
            pins(&readonly.whole, &readonly.held, GrantKind::ReadOnly)?,
            GrantKind::ReadOnly,
        ),
        (
            carved
                .into_iter()
                .map(|dir| FrozenPin::held(&dir.into_located(), GrantKind::List))
                .collect::<Result<Vec<_>, _>>()?,
            GrantKind::List,
        ),
    ];
    // Image and carved grants depend on this launch.
    let mut names = BTreeSet::new();
    for (pins, kind) in pinned {
        for pin in pins {
            names.insert(ensure_grant(fs_cap_sids, &pin, kind, cancel)?);
        }
    }
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "sandbox-win",
        "confine: {} fs capability/ies, {} first ensured this session, in {:?}",
        names.len(),
        fs_cap_sids.len() - known,
        t_grants.elapsed(),
    );

    let network = (projection.net.is_none())
        .then(|| ensure_network_caps(network_caps))
        .transpose()?;
    let filesystem: Vec<_> = names
        .iter()
        .map(|name| Arc::clone(&fs_cap_sids[name]))
        .collect();

    // Against the very package and capabilities the spawn is handed, so what
    // is checked is the token the child gets.
    #[cfg(debug_assertions)]
    let t_deny = std::time::Instant::now();
    if !lists.deny.is_empty() {
        let capabilities = super::appcontainer::capability_entries(&filesystem, network.as_deref());
        let access = dacl::ContainerAccess::of(profile_sid.sid(), &capabilities)?;
        for denied in &denied {
            dacl::ensure_unreachable(denied, &access, cancel)?;
        }
    }
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "sandbox-win",
        "confine: {} exclusion(s) proven unreachable in {:?}",
        lists.deny.len(),
        t_deny.elapsed(),
    );
    #[cfg(debug_assertions)]
    crate::dbg_trace!("sandbox-win", "confine: total {:?}", t_confine.elapsed());
    Ok(SecurityCapabilitiesAttr::new(
        profile_sid,
        filesystem,
        network,
    ))
}

/// Ensure `pin`'s grant of `kind`, once per session, and name its capability.
fn ensure_grant(
    fs_cap_sids: &mut HashMap<String, Arc<OwnedCapabilitySid>>,
    pin: &FrozenPin,
    kind: GrantKind,
    cancel: &Scope,
) -> Result<String, Unstarted> {
    let name = dacl::fs_capability_name(pin.name(), kind);
    if !fs_cap_sids.contains_key(&name) {
        let sid = OwnedCapabilitySid::from_capability_name(&name).map_err(|e| {
            prepare(
                PrepareStep::FilesystemCapabilitySid,
                PrepareSubject::Capability(name.clone()),
                &e,
            )
        })?;
        let sid_string = sid.sid_string().map_err(|e| {
            prepare(
                PrepareStep::SidString,
                PrepareSubject::Capability(name.clone()),
                &e,
            )
        })?;
        dacl::ensure_frozen_grant(pin, &sid_string, kind, cancel)?;
        fs_cap_sids.insert(name.clone(), Arc::new(sid));
    }
    Ok(name)
}

/// Use frozen allowance positions for stamp keys. Reject a universal prefix
/// with exclusions before stamping: it spans all volumes and cannot be
/// expressed as a single Windows path. The policy has already handled `deny_all`.
fn positions(region: &[FsAllow], excluding: bool) -> Result<Vec<&RealPath>, Error> {
    let positions: Option<Vec<_>> = region.iter().map(FsAllow::real).collect();
    positions.ok_or_else(|| {
        refused(LaunchFailure::Unavailable(UnavailableFailure::Unsupported(
            UnsupportedConfinement::WindowsEveryPath { excluding },
        )))
    })
}

/// Before minting or stamping, reject exclusions intersecting an allowance
/// still granted whole. Compare frozen real paths with the conservative
/// exclusion-name comparison.
fn refuse_deny_meeting_grant(granted: &[&RealPath], denied: &[RealPath]) -> Result<(), Error> {
    for d in denied {
        for g in granted {
            if d.contains_folded(g) || g.contains_folded(d) {
                let (d, g) = (shown(d.as_path()), shown(g.as_path()));
                return Err(refused(LaunchFailure::Unavailable(
                    UnavailableFailure::Unsupported(
                        UnsupportedConfinement::WindowsAllowanceExclusion {
                            granted: g,
                            denied: d,
                        },
                    ),
                )));
            }
        }
    }
    Ok(())
}

/// Recovery failures are logged; they do not prevent session startup.
pub(crate) fn boot_recover() {
    match dacl::recover_orphaned_state() {
        Ok(report) => {
            if report.files_processed > 0 {
                crate::dbg_trace!(
                    "sandbox-win",
                    "orphan DACL recovery: {} ledger(s) processed, \
                     {} profile(s) deleted",
                    report.files_processed,
                    report.profiles_deleted,
                );
            }
            #[cfg(debug_assertions)]
            for e in &report.errors {
                crate::dbg_trace!("sandbox-win", "orphan DACL recovery: {e}");
            }
        }
        #[cfg_attr(not(debug_assertions), allow(unused_variables))]
        Err(e) => crate::dbg_trace!("sandbox-win", "orphan DACL recovery failed: {e}"),
    }
}

/// Delete the session's profile registrations and leave capability ACEs in
/// place. Idempotent; boot recovery retries registrations left in the ledger.
pub(crate) fn teardown() {
    let Some(sandbox) = cell().lock_ignore_poison().take() else {
        return;
    };
    #[cfg(debug_assertions)]
    let t_teardown = std::time::Instant::now();
    let SessionSandbox {
        mut dacl,
        network_caps: _,
        fs_cap_sids: _,
        projections,
        next_profile_index: _,
    } = sandbox;
    for profile in projections.into_values() {
        let name = profile.name().to_string();
        match profile.delete() {
            Ok(()) => {
                if let Err(e) = dacl.forget_profile(&name) {
                    crate::io::terminal::shell_warning(&format!(
                        "sandbox session teardown: ledger update for profile {name} failed: {e}"
                    ));
                }
            }
            Err(e) => {
                // The name stays ledgered; the next boot's sweep retries.
                crate::io::terminal::shell_warning(&format!(
                    "sandbox session teardown: delete AppContainer profile {name} failed: {e}"
                ));
            }
        }
    }
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "sandbox-win",
        "teardown: profiles deleted in {:?}",
        t_teardown.elapsed()
    );
}

/// Preserve cancellations as stops and keep redirect, Unicode, and reachable
/// exclusion failures distinct from stamp errors.
impl From<DaclError> for Unstarted {
    fn from(e: DaclError) -> Self {
        match e.failure() {
            Ok(cause) => Self::Refused(refused(LaunchFailure::Dacl(cause))),
            Err(stop) => Self::Stopped(stop.clone()),
        }
    }
}

fn prepare(step: PrepareStep, subject: PrepareSubject, e: &AppContainerError) -> Error {
    refused(LaunchFailure::Prepare(PrepareFailure {
        step,
        subject,
        cause: e.cause(),
    }))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
