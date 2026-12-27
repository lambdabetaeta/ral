//! Session-scoped `AppContainer` confinement. Sorted, deduplicated filesystem
//! projections key separate named-object namespaces. Each launch gets its own
//! capability SIDs, keyed by canonical path and grant kind. Profile names
//! identify their creator so boot can reclaim registrations from dead processes.
//!
//! [`confine`] carves nested exclusions, rejects exclusions at or above a
//! remaining allowance, and checks the resulting token against the live tree.
//! Capability ACEs persist after [`teardown`]; they apply only to tokens that
//! hold the capability and still require access in the user/group pass.
//! A running child retains the authority of the token it started with.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, TryLockError};

use crate::authority::policy::{FsAllow, FsOp};
use crate::authority::sandbox::carve;
use crate::authority::sandbox::launch::refused;
use crate::authority::sandbox::{FsLists, SandboxProjection};
use crate::error::Error;
use crate::fact::{
    LaunchFailure, PrepareCause, PrepareFailure, PrepareStep, UnavailableFailure,
    UnsupportedConfinement,
};
use crate::path::{Installing, Located, RealPath, Walked, shown};
use crate::process::cancel::Scope;
use crate::process::{POLL_SLICE, Unstarted};
use crate::sync::LockExt as _;

use super::appcontainer::{
    self, AppContainerProfile, CapabilitySids, OwnedCapabilitySid, OwnedContainerSid,
    SecurityCapabilitiesAttr,
};
use super::dacl::{self, DaclError, FrozenPin, GrantKind};

/// Filesystem projection key for the profile's named-object namespace.
/// Filesystem and network capabilities are selected per launch.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProjectionKey {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
    deny: Vec<(FsOp, PathBuf)>,
}

/// The session's projection profiles and ensured capabilities.
struct SessionSandbox {
    network_caps: Option<Arc<CapabilitySids>>,
    /// By capability name.
    fs_cap_sids: HashMap<String, Arc<OwnedCapabilitySid>>,
    projections: HashMap<ProjectionKey, AppContainerProfile>,
}

fn cell() -> &'static Mutex<Option<SessionSandbox>> {
    static SESSION: LazyLock<Mutex<Option<SessionSandbox>>> = LazyLock::new(|| Mutex::new(None));
    &SESSION
}

impl SessionSandbox {
    fn create() -> Self {
        Self {
            network_caps: None,
            fs_cap_sids: HashMap::new(),
            projections: HashMap::new(),
        }
    }

    /// Reuse only the profile held for `key`; each registration attempt gets a fresh name.
    fn profile_sid(&mut self, key: ProjectionKey) -> Result<Arc<OwnedContainerSid>, Unstarted> {
        let vacant = match self.projections.entry(key) {
            Entry::Occupied(known) => return Ok(known.get().sid()),
            Entry::Vacant(vacant) => vacant,
        };
        let prepare_create = |e: io::Error| prepare(PrepareStep::AppContainerProfileName, e.into());
        let (pid, started) = appcontainer::creator().map_err(prepare_create)?;
        static NEXT_PROFILE_INDEX: AtomicU32 = AtomicU32::new(0);
        let index = NEXT_PROFILE_INDEX
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |index| {
                index.checked_add(1)
            })
            .map_err(|_| {
                prepare_create(io::Error::other(
                    "this process has exhausted its AppContainer profile names; restart ral",
                ))
            })?;
        let name = profile_name(pid, started, index);
        let profile =
            AppContainerProfile::create(&name).map_err(|e| refused(LaunchFailure::Prepare(e)))?;
        Ok(vacant.insert(profile).sid())
    }
}

/// Cache the SIDs for online launches. Offline launches omit both capabilities.
fn ensure_network_caps(
    slot: &mut Option<Arc<CapabilitySids>>,
) -> Result<Arc<CapabilitySids>, Error> {
    if slot.is_none() {
        let caps =
            CapabilitySids::build().map_err(|e| prepare(PrepareStep::NetworkCapabilitySids, e))?;
        *slot = Some(Arc::new(caps));
    }
    Ok(Arc::clone(slot.as_ref().expect("network caps built above")))
}

/// Encode the creator and process-wide index in at most 51 characters.
fn profile_name(pid: u32, started: u64, index: u32) -> String {
    format!("ral.sandbox.{pid}.{started:016x}.p{index}")
}

fn creator_of(name: &str) -> Option<(u32, u64)> {
    let mut parts = name.strip_prefix("ral.sandbox.")?.splitn(3, '.');
    let pid = parts.next()?.parse().ok()?;
    let started = u64::from_str_radix(parts.next()?, 16).ok()?;
    let index = parts.next()?.strip_prefix('p')?.parse().ok()?;
    (profile_name(pid, started, index) == name).then_some((pid, started))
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
/// access through hard links, but for a write denial that no written place meets.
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
    let mut guard = loop {
        match cell().try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::Poisoned(guard)) => break guard.into_inner(),
            Err(TryLockError::WouldBlock) => {
                cancel.poll()?;
                std::thread::sleep(POLL_SLICE);
            }
        }
    };
    let sandbox = guard.get_or_insert_with(SessionSandbox::create);

    // Empty when fs is `Unrestricted`: an AppContainer is deny-by-default, so
    // an unattenuated projection grants nothing but the image and rests on the
    // ambient ALL APPLICATION PACKAGES grants.
    let empty = FsLists::default();
    let lists = projection.fs.lists().unwrap_or(&empty);
    let excluding = !lists.deny.is_empty();
    let (read, write) = (
        positions(&lists.read, excluding)?,
        positions(&lists.write, excluding)?,
    );
    // The followed position alone: carving never grants a link entry, and
    // `ensure_unreachable` would refuse a link's own.
    let denied: Vec<(FsOp, RealPath)> = (lists.deny.iter())
        .map(|(from, deny)| (*from, deny.real.followed().real().clone()))
        .collect();
    let readwrite: Vec<RealPath> = write.iter().map(|&p| p.clone()).collect();
    // A written place that holds a write denial is carved for writing, so is
    // granted for reading too.
    let unwritable_within = |place: &RealPath| {
        (denied.iter()).any(|(from, d)| *from == FsOp::Write && place.contains_folded(d))
    };
    let readonly: Vec<RealPath> = (read.iter())
        .filter(|p| !write.contains(p) || unwritable_within(p))
        .map(|&p| p.clone())
        .collect();
    let exclusions = |op| -> Vec<_> { lists.denied(op).map(|d| &d.real).collect() };
    let readwrite = carve::carve(&readwrite, &exclusions(FsOp::Write))
        .map_err(|e| refused(LaunchFailure::Projection(e)))?;
    let mut readonly = carve::carve(&readonly, &exclusions(FsOp::Read))
        .map_err(|e| refused(LaunchFailure::Projection(e)))?;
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
    let writable: Vec<&RealPath> = (readwrite.whole.iter())
        .chain(readwrite.held.iter().map(Located::real))
        .collect();
    let granted: Vec<&RealPath> = (writable.iter().copied())
        .chain(&readonly.whole)
        .chain(readonly.held.iter().map(Located::real))
        .collect();
    for (from, at) in &denied {
        let met = match from {
            FsOp::Read => &granted,
            FsOp::Write => &writable,
        };
        refuse_deny_meeting_grant(met, at)?;
    }
    let as_paths = |positions: &[&RealPath]| -> Vec<PathBuf> {
        positions
            .iter()
            .map(|p| p.as_path().to_path_buf())
            .collect()
    };
    let profile_sid = sandbox.profile_sid(ProjectionKey {
        read: as_paths(&read),
        write: as_paths(&write),
        deny: (denied.iter())
            .map(|(from, p)| (*from, p.as_path().to_path_buf()))
            .collect(),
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
        "confine: {} fs capability/ies, {} new to this session, in {:?}",
        names.len(),
        fs_cap_sids.len() - known,
        t_grants.elapsed(),
    );

    let network = (!projection.offline)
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
        // Writing is given in the written places alone, and the walk reads every object's rights.
        let given = |(from, at): &&(FsOp, RealPath)| {
            *from == FsOp::Read || write.iter().any(|place| place.overlaps_folded(at))
        };
        for (from, denied) in denied.iter().filter(given) {
            dacl::ensure_unreachable(denied, *from, &access, cancel)?;
        }
    }
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "sandbox-win",
        "confine: {} exclusion(s) checked in {:?}",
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

/// Ensure `pin`'s grant of `kind`, and name its capability.
fn ensure_grant(
    fs_cap_sids: &mut HashMap<String, Arc<OwnedCapabilitySid>>,
    pin: &FrozenPin,
    kind: GrantKind,
    cancel: &Scope,
) -> Result<String, Unstarted> {
    let name = dacl::fs_capability_name(pin.name(), kind);
    let sid = match fs_cap_sids.entry(name.clone()) {
        Entry::Occupied(known) => known.into_mut(),
        Entry::Vacant(vacant) => {
            let sid = OwnedCapabilitySid::from_capability_name(&name)
                .map_err(|e| prepare(PrepareStep::FilesystemCapabilitySid(name.clone()), e))?;
            vacant.insert(Arc::new(sid))
        }
    };
    let sid_string = sid
        .sid_string()
        .map_err(|e| prepare(PrepareStep::SidString(name.clone()), e))?;
    // At every launch: another object may be at the path that was stamped before.
    dacl::ensure_frozen_grant(pin, &sid_string, kind, cancel)?;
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
fn refuse_deny_meeting_grant(granted: &[&RealPath], denied: &RealPath) -> Result<(), Error> {
    match granted.iter().find(|g| denied.overlaps_folded(g)) {
        None => Ok(()),
        Some(g) => Err(refused(LaunchFailure::Unavailable(
            UnavailableFailure::Unsupported(UnsupportedConfinement::WindowsAllowanceExclusion {
                granted: shown(g.as_path()),
                denied: shown(denied.as_path()),
            }),
        ))),
    }
}

/// Reclaim this user's ral profiles whose creators are known to be gone.
pub(crate) fn boot_recover() {
    let names = match appcontainer::registered_profiles() {
        Ok(names) => names,
        Err(e) => {
            crate::dbg_trace!(
                "sandbox-win",
                "AppContainer profile recovery: enumeration failed: {e}"
            );
            return;
        }
    };
    let listed = names.len();
    let mut deleted = 0usize;
    for name in names {
        let Some((pid, started)) = creator_of(&name) else {
            continue;
        };
        if appcontainer::alive(pid, started) {
            continue;
        }
        match appcontainer::delete_profile_by_name(&name) {
            Ok(()) => deleted += 1,
            Err(e) => crate::dbg_trace!(
                "sandbox-win",
                "AppContainer profile recovery: delete {name} failed: {e}"
            ),
        }
    }
    if listed > 0 {
        crate::dbg_trace!(
            "sandbox-win",
            "AppContainer profile recovery: {listed} profile(s) listed, {deleted} deleted"
        );
    }
}

/// Delete the session's profile registrations and leave capability ACEs in
/// place. Boot recovery retries failed deletions once this process is gone.
pub(crate) fn teardown() {
    let Some(sandbox) = cell().lock_ignore_poison().take() else {
        return;
    };
    #[cfg(debug_assertions)]
    let t_teardown = std::time::Instant::now();
    for profile in sandbox.projections.into_values() {
        let name = profile.name().to_owned();
        if let Err(e) = profile.delete() {
            crate::io::terminal::shell_warning(&format!(
                "sandbox session teardown: delete AppContainer profile {name} failed: {e}; the next boot after this process is gone will retry deletion"
            ));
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
        match e {
            DaclError::Failed(cause) => Self::Refused(refused(LaunchFailure::Dacl(cause))),
            DaclError::Cancelled(stop) => Self::Stopped(stop),
        }
    }
}

fn prepare(step: PrepareStep, cause: PrepareCause) -> Error {
    refused(LaunchFailure::Prepare(PrepareFailure { step, cause }))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
