//! Windows judges a path by its name at each access, so a denial holds only
//! while the folders above the denied object keep their names.

use std::collections::BTreeSet;
use std::{fs, io};

use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

use crate::authority::policy::FsOp;
use crate::authority::sandbox::TOKEN;
use crate::authority::sandbox::launch::refused;
use crate::fact::{LaunchFailure, PlaceFailure, RedirectedTargetKind};
use crate::path::{
    Dir, Installing, Kind, LeafMode, Located, RealPath, is_loop, is_volume_guid, shown,
};
use crate::process::Unstarted;
use crate::process::cancel::Scope;
use crate::site::{Silent, site};

/// Whether something stands at `place`, which a grant allows: on a local fixed
/// volume, under this name, reached through no link.
pub(super) fn stands(place: &RealPath) -> Result<bool, PlaceFailure> {
    let held = place.open_nofollow(&TOKEN);
    let Some(held) = held.map_err(|e| unopened(place, &e))? else {
        return Ok(false);
    };
    check(place, held.local_name())?;
    Ok(true)
}

/// What a launch's denials come to on disk.
pub(super) struct Held {
    /// The folders in written places that hold something denied, each with all
    /// above it. Nobody can move or delete them until this is dropped.
    _folders: Vec<Dir<Installing>>,
    /// Every place where something denied lies, with the least op taken away there.
    pub(super) denied: Vec<(FsOp, RealPath)>,
}

/// Find and hold what `denied` names, under every name it has. A place whose
/// folder is missing becomes the first name on its way that is missing.
pub(super) fn hold(
    mut pending: Vec<(FsOp, RealPath)>,
    write: &[RealPath],
    cancel: &Scope,
) -> Result<Held, Unstarted> {
    let (mut seen, mut denied, mut folders) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    while let Some((op, place)) = pending.pop() {
        cancel.poll()?;
        if !seen.insert((op, place.clone())) {
            continue;
        }
        let Some((folder, at)) = folder_of(place.clone())? else {
            continue;
        };
        let matters = op == FsOp::Read || write.iter().any(|w| w.overlaps_folded(&at));
        if at == place && matters {
            let names = other_names(&at, cancel)?;
            pending.extend(names.into_iter().map(|name| (op, name)));
        }
        if write.iter().any(|w| w.contains_folded(&at)) {
            folders.push(folder);
        }
        denied.insert((op, at));
    }
    Ok(Held {
        _folders: folders,
        denied: denied.into_iter().collect(),
    })
}

/// The deepest folder that is there on the way to `at`, held, and the first
/// name past it, or `at` itself; a root is its own folder. `None` where not
/// even the root is there.
fn folder_of(mut at: RealPath) -> Result<Option<(Dir<Installing>, RealPath)>, PlaceFailure> {
    loop {
        let above = at.parent();
        let named = above.as_ref().unwrap_or(&at);
        let opened = named.open_dir_nofollow(&TOKEN).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) {
                let folder = shown(named.as_path());
                PlaceFailure::Moving { folder }
            } else {
                unopened(named, &e)
            }
        })?;
        if let Some(folder) = opened {
            check(named, folder.local_name())?;
            return Ok(Some((folder, at)));
        }
        let Some(above) = above else {
            return Ok(None);
        };
        at = above;
    }
}

/// The names outside `at` of the files that are at `at` or beneath it.
fn other_names(at: &RealPath, cancel: &Scope) -> Result<Vec<RealPath>, Unstarted> {
    let (mut names, mut folders) = (Vec::new(), Vec::new());
    let held = at.open_nofollow(&TOKEN).map_err(|e| unopened(at, &e))?;
    match held.map(Located::into_dir) {
        Some(Ok(folder)) => folders.push(folder),
        Some(Err(file)) => names = file.link_names().map_err(|e| unseen(at, &e))?,
        None => {}
    }
    while let Some(folder) = folders.pop() {
        cancel.poll()?;
        let listing = folder.read_dir().map_err(|e| unseen(folder.real(), &e))?;
        for entry in listing {
            let (name, found) = entry.into_parts();
            let walked = found.and_then(|found| match found.stat.kind {
                Kind::Dir => folder.open_dir(&name).map(|child| folders.push(child)),
                Kind::File => (folder.locate(&name, LeafMode::NoFollow))
                    .and_then(|file| file.link_names())
                    .map(|more| names.extend(more)),
                Kind::Symlink | Kind::Other => Ok(()),
            });
            // Gone since it was listed: nothing to reach.
            if let Err(e) = walked
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(unseen(&folder.real().child(&name), &e).into());
            }
        }
    }
    names.retain(|name| !at.contains_folded(name));
    Ok(names)
}

/// The walk compares places by name, so Windows must call the object held for
/// `named` by that name, on a volume it can confine.
fn check(named: &RealPath, found: io::Result<Option<RealPath>>) -> Result<(), PlaceFailure> {
    match found.map_err(|e| unseen(named, &e))? {
        None => Err(PlaceFailure::NotLocal(shown(named.as_path()))),
        Some(found) if found.same_folded(named) => Ok(()),
        Some(found) => Err(PlaceFailure::Renamed {
            named: shown(named.as_path()),
            found: shown(found.as_path()),
        }),
    }
}

fn unopened(place: &RealPath, error: &io::Error) -> PlaceFailure {
    if is_loop(error) {
        redirected(place)
    } else {
        unseen(place, error)
    }
}

fn unseen(at: &RealPath, error: &io::Error) -> PlaceFailure {
    PlaceFailure::Unseen {
        at: shown(at.as_path()),
        cause: Box::new(crate::io::failure(error)),
    }
}

/// Names the topmost link on the way to `named`: a position is refused exactly
/// when it is a link or lies beneath one.
fn redirected(named: &RealPath) -> PlaceFailure {
    let at = std::iter::successors(Some(named.clone()), RealPath::parent)
        .take_while(|at| at.open_nofollow(&TOKEN).is_err_and(|e| is_loop(&e)))
        .last()
        .unwrap_or_else(|| named.clone());
    let target = site!(Silent::DaclFrozenLink, fs::read_link(at.as_path()));
    let target_kind = match target {
        Ok(target) if is_volume_guid(&target) => RedirectedTargetKind::MountedVolume,
        Ok(_) => RedirectedTargetKind::JunctionOrLink,
        Err(_) => RedirectedTargetKind::ReparsePoint,
    };
    PlaceFailure::Redirected {
        named: shown(named.as_path()),
        at: shown(at.as_path()),
        target_kind,
    }
}

impl From<PlaceFailure> for Unstarted {
    fn from(failure: PlaceFailure) -> Self {
        Self::Refused(refused(LaunchFailure::Place(failure)))
    }
}
