//! Walk frozen allowances relative to held parents. Reject redirecting
//! reparse points at any component; nonredirecting reparse points can be
//! held. Reopen the leaf by handle so probes and stamps use the checked object.

use std::fs;
use std::io;
use std::os::windows::io::OwnedHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_READ_ATTRIBUTES, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};

use super::acl::Target;
use super::{DaclError, GrantKind};
use crate::authority::sandbox::TOKEN;
use crate::fact::{DaclFailure, RedirectedTargetKind};
use crate::path::{Installing, Located, RealPath, is_loop, is_volume_guid, shown, utf8};
use crate::site::{Silent, site};
use crate::text::quote_native;

/// A frozen real path, its leaf held open, and the text of its name: a
/// Windows grant names its object by text.
pub(crate) struct FrozenPin {
    real: RealPath,
    name: String,
    leaf: OwnedHandle,
}

impl FrozenPin {
    /// Hold `real` on a local fixed volume with a Unicode name. Reject
    /// redirecting reparse points; return `None` for an absent path.
    /// Reopening a read-write directory requests `WRITE_OWNER` for its label.
    pub(crate) fn open(real: &RealPath, kind: GrantKind) -> Result<Option<Self>, DaclError> {
        let held = match real.open_nofollow(&TOKEN) {
            Ok(Some(held)) => held,
            Ok(None) => return Ok(None),
            Err(e) if is_loop(&e) => return Err(redirected(real)),
            Err(e) => {
                return Err(unheld(
                    real.as_path(),
                    crate::fact::DaclOperation::OpenFrozenPath,
                    &e,
                ));
            }
        };
        Self::held(&held, kind).map(Some)
    }

    /// Pin the examined object without resolving its name again.
    pub(crate) fn held(held: &Located<Installing>, kind: GrantKind) -> Result<Self, DaclError> {
        let real = held.real();
        let name = utf8(real.as_path())
            .map_err(|_| DaclFailure::NotUnicode(quote_native(real.as_path().as_os_str())))?
            .to_owned();
        let local = held.local_name().map_err(|e| {
            unheld(
                real.as_path(),
                crate::fact::DaclOperation::ProbeLocalVolume,
                &e,
            )
        })?;
        if local.is_none() {
            return Err(DaclFailure::NotLocal(shown(real.as_path())).into());
        }
        // Keep the handle without denied stamping rights. A write that needs
        // them reports `ERROR_ACCESS_DENIED`.
        let ladder: &[u32] = match kind {
            GrantKind::ReadWrite => &[WRITE_DAC | WRITE_OWNER, WRITE_DAC, 0],
            GrantKind::ReadOnly | GrantKind::List => &[WRITE_DAC, 0],
        };
        let (&bare, richer) = ladder.split_last().expect("the ladder is not empty");
        let reopen = |rights| held.reopen(READ_CONTROL | FILE_READ_ATTRIBUTES | rights);
        let leaf = richer
            .iter()
            .find_map(|&rights| match reopen(rights) {
                Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed()) => None,
                reopened => Some(reopened),
            })
            .unwrap_or_else(|| reopen(bare))
            .map_err(|e| {
                unheld(
                    real.as_path(),
                    crate::fact::DaclOperation::ReopenFrozenPath,
                    &e,
                )
            })?;
        Ok(Self {
            real: real.clone(),
            name,
            leaf: leaf.into(),
        })
    }

    /// The text of the path, which the capability name and the stamp keys are
    /// taken from.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn target(&self) -> Target<'_> {
        Target {
            handle: &self.leaf,
            path: self.real.as_path(),
            name: &self.name,
        }
    }
}

/// The refusal of a position the walk found redirected: the topmost position
/// on its way that is itself refused, with where it leads. A position is
/// refused exactly when it is a link or lies beneath one, so the refusals run
/// from `real` up to that link.
fn redirected(real: &RealPath) -> DaclError {
    let root = std::iter::successors(Some(real.clone()), RealPath::parent)
        .last()
        .expect("a position is its own ancestor");
    let at = std::iter::once(real.clone())
        .chain(real.ancestors_within(&root))
        .take_while(|at| at.open_nofollow(&TOKEN).is_err_and(|e| is_loop(&e)))
        .last()
        .unwrap_or_else(|| real.clone());
    let target = site!(Silent::DaclFrozenLink, fs::read_link(at.as_path()));
    DaclFailure::Redirected {
        granted: shown(real.as_path()),
        at: shown(at.as_path()),
        target_kind: target_kind(target.ok().as_deref()),
    }
    .into()
}

/// What an allowance's path now meets, with no word of where it leads.
fn target_kind(target: Option<&Path>) -> RedirectedTargetKind {
    match target {
        Some(target) if is_volume_guid(target) => RedirectedTargetKind::MountedVolume,
        Some(_) => RedirectedTargetKind::JunctionOrLink,
        None => RedirectedTargetKind::ReparsePoint,
    }
}

fn unheld(at: &Path, op: crate::fact::DaclOperation, e: &io::Error) -> DaclError {
    super::acl::win32_io(at, op, e)
}

/// Pin current allowances before consulting the session memo so replacements
/// by junctions still cause refusal. Skip absent paths.
pub(crate) fn pin_all(paths: &[RealPath], kind: GrantKind) -> Result<Vec<FrozenPin>, DaclError> {
    paths
        .iter()
        .filter_map(|p| FrozenPin::open(p, kind).transpose())
        .collect()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
