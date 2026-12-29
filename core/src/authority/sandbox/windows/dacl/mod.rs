// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `filesystem_dacl.rs` in Microsoft's mxc at 0e7c3dd.

//! Persistent capability-ACE stamping for the `AppContainer` sandbox backend.
//!
//! A stamp names a capability by canonical path and [`GrantKind`]. A stamp
//! may be reused only when its completion entry and descriptor probe agree.
//! The completion entry is cleared before stamping and recorded after it.
//!
//! Read-write directories inherit a `Low` integrity label onto directories
//! only. Exclusions are carved before stamping and checked for each launch.
//!
//! See `docs/ral-wiki/internals/windows-appcontainer.md` for the access model.

use crate::fact::{DaclFailure, DaclOperation, IoCause};
use crate::own::OwnError;
use crate::process::cancel::{Cancellation, Scope};
use std::fmt::Write as _;
use std::io;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};

mod acl;
mod deny;
mod frozen;
mod mutex;
mod stamp;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

use acl::{
    AceType, OICI_ACE_FLAGS, Security, Target, appcontainer_already_grants, apply_explicit_ace,
    apply_mandatory_label_ace, explicit_ace_for_sid, low_integrity_label_present,
};
pub(crate) use deny::{ContainerAccess, ensure_unreachable};
pub(crate) use frozen::{FrozenPin, pin_all};
use stamp::{Stamp, ensure_stamped};

/// `FILE_TRAVERSE` and `FILE_EXECUTE` share a bit; rw prefixes need traversal.
const RW_MASK: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;

/// Rights stamped on a read-only prefix; execute is there for the same
/// `FILE_TRAVERSE` reason as [`RW_MASK`].
const RO_MASK: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;

/// The three access shapes a grant stamps. Each keys its own capability name
/// and its own stamp-store entry, so read-only coverage never satisfies a
/// read-write request, and a carved directory's listing never stands for a
/// grant of what is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GrantKind {
    ReadWrite,
    ReadOnly,
    /// A directory carved around an exclusion (`authority::sandbox::carve`): read-only
    /// rights on the directory object alone, by an ACE nothing inherits, so
    /// the child may traverse it, enter it and list its names, and reaches no
    /// entry through it — an entry made there later included.
    List,
}

impl GrantKind {
    fn mask(self) -> u32 {
        match self {
            Self::ReadWrite => RW_MASK,
            Self::ReadOnly | Self::List => RO_MASK,
        }
    }

    /// Whether the ACE reaches what lies beneath a directory.
    fn inherits(self) -> bool {
        match self {
            Self::ReadWrite | Self::ReadOnly => true,
            Self::List => false,
        }
    }

    /// The capability-name segment, doubling as the stamp-store key prefix.
    fn tag(self) -> &'static str {
        match self {
            Self::ReadWrite => "rw",
            Self::ReadOnly => "ro",
            Self::List => "ls",
        }
    }
}

const _: () = {
    assert!(
        (RW_MASK & RO_MASK) == RO_MASK,
        "RW must be a superset of RO"
    );
    // FILE_TRAVERSE and FILE_EXECUTE are both 0x20, inside FILE_GENERIC_EXECUTE.
    assert!(RW_MASK & 0x20 == 0x20, "RW must grant FILE_TRAVERSE");
    assert!(RO_MASK & 0x20 == 0x20, "RO must grant FILE_TRAVERSE");
};

/// Why pinning, stamping or verifying a filesystem grant or exclusion ended.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DaclError {
    #[error("{0}")]
    Failed(DaclFailure),
    /// Cancellation between stamps preserves completed stamps.
    #[error("{0}")]
    Cancelled(Cancellation),
}

impl From<DaclFailure> for DaclError {
    fn from(failure: DaclFailure) -> Self {
        Self::Failed(failure)
    }
}

impl From<io::Error> for DaclError {
    fn from(e: io::Error) -> Self {
        DaclFailure::StoreIo(Box::new(crate::io::failure(&e))).into()
    }
}

impl From<OwnError> for DaclError {
    fn from(e: OwnError) -> Self {
        DaclFailure::StoreIo(Box::new(IoCause::from(&e))).into()
    }
}

/// The stamp loops' poll point: a chain of atomic loads, so it costs nothing
/// against the security write it guards.
fn cancelled(cancel: &Scope) -> Result<(), DaclError> {
    cancel.poll().map_err(DaclError::Cancelled)
}

/// The capability name whose derived SID carries one `(path, kind)` grant.
/// Deterministic across sessions and machines — that is what lets a stamp be
/// paid once and matched forever — and collision-resistant, since two paths
/// sharing a name would silently merge their authority: the name embeds 128
/// bits of the canonical path's SHA-256, short enough to stay well inside any
/// capability-name length the OS might enforce. The canonical spelling, as the
/// text [`FrozenPin::name`] holds, is hashed as-is, not case-folded:
/// canonicalisation already yields one spelling per object, and folding would
/// merge two genuinely distinct names in an NTFS case-sensitive directory into
/// one authority.
pub(crate) fn fs_capability_name(name: &str, kind: GrantKind) -> String {
    let digest = <sha2::Sha256 as sha2::Digest>::digest(name.as_bytes());
    let mut capability = format!("ral.fs.{}.", kind.tag());
    for b in &digest[..16] {
        let _ = write!(capability, "{b:02x}");
    }
    capability
}

/// Ensure the persistent ACE for a frozen allowance's `kind` under `sid_str` —
/// the SID [`fs_capability_name`] derives to — applied through the handle
/// [`FrozenPin`] holds, so the object checked is the object stamped; and, for
/// a read-write grant, the mandatory label alongside it when the target is a
/// directory.
///
/// A read-write grant is two mutations, so each answers for itself through
/// [`ensure_stamped`] and neither may speak for the other: the label is asked
/// *before* anything about the ACE, since a witness that only knows the DACL
/// would otherwise wave through as complete a grant some earlier ral stamped
/// when the label half did not yet exist — and, nothing here reverting, that
/// path would stay unwritable for good with no witness able to say why. The ACE
/// is skipped where the well-known `AppContainer` SIDs already admit `kind`, or
/// where both of its witnesses hold: the stamp store records a completed
/// propagation, and the root's own DACL still carries it. A stamp already
/// recorded needs no `WRITE_DAC`: only the write that would be new fails, as
/// `WriteDacDenied`. `cancel` is polled before each apply; Win32's own
/// propagation is not interruptible.
pub(crate) fn ensure_frozen_grant(
    pin: &FrozenPin,
    sid_str: &str,
    kind: GrantKind,
    cancel: &Scope,
) -> Result<(), DaclError> {
    cancelled(cancel)?;
    let target = pin.target();
    // Before the label too, so that a refused object is left as it was.
    Security::permissions(target)?;
    let inheritable = kind.inherits()
        && target
            .is_dir()
            .map_err(|e| acl::win32_io(target.path, DaclOperation::Metadata, &e))?;
    // Mandatory-integrity runs before the AppContainer check; a `Low`-IL child
    // can create entries only in a directory labeled `Low` or below.
    if kind == GrantKind::ReadWrite && inheritable {
        ensure_stamped(
            target,
            Stamp::Label,
            cancel,
            low_integrity_label_present,
            apply_mandatory_label_ace,
        )?;
    }
    // Skip the ACE (never the label) where well-known AppContainer SIDs already
    // grant `kind`, so unowned roots like `System32` do not fail on `WRITE_DAC`
    // (after mxc `dispatcher.rs::filter_paths_needing_grant`).
    if appcontainer_already_grants(target, kind.mask()) {
        return Ok(());
    }
    ensure_stamped(
        target,
        Stamp::Grant(kind),
        cancel,
        |t| capability_ace_present(t, sid_str, kind, inheritable),
        |t| apply_explicit_ace(t, sid_str, kind.mask(), inheritable),
    )
}

/// Whether `target`'s own DACL already carries the stamp: an explicit allow
/// ACE for `sid_str` covering `kind`'s whole mask, inheriting exactly when
/// `inheritable`. An unreadable DACL answers `false` —
/// attempt the real grant and let it fail loudly, the same posture as
/// [`appcontainer_already_grants`].
fn capability_ace_present(
    target: Target<'_>,
    sid_str: &str,
    kind: GrantKind,
    inheritable: bool,
) -> bool {
    explicit_ace_for_sid(target, sid_str, |ace_type, mask, flags| {
        ace_type == AceType::Allow
            && (mask & kind.mask()) == kind.mask()
            && (flags & OICI_ACE_FLAGS) == if inheritable { OICI_ACE_FLAGS } else { 0 }
    })
    .unwrap_or(false)
}
