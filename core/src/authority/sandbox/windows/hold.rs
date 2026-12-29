//! Windows judges a path by its name at each access, and follows a link when it
//! takes the list. So the list holds only while what it names, and the folders
//! above, stay where they are.

use std::collections::BTreeSet;
use std::fs::File;
use std::io;

use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, TRUE};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

use super::policy::verbatim;
use crate::authority::policy::FsOp;
use crate::authority::sandbox::TOKEN;
use crate::authority::sandbox::launch::refused;
use crate::fact::{LaunchFailure, PlaceFailure};
use crate::path::{
    Dir, EntryName, Installing, Kind, LeafMode, LexicalPath, Located, RealPath, local_name,
    loop_trace, shown, walk_lenient,
};
use crate::process::Unstarted;
use crate::process::cancel::Scope;
use crate::process::launch::Pin;

/// What a launch's grant comes to on disk.
pub(super) struct Held {
    /// The places given to read and to write that are there.
    pub(super) read: Vec<RealPath>,
    pub(super) write: Vec<RealPath>,
    /// Every place where something denied lies, with the least op taken away there.
    pub(super) denied: Vec<(FsOp, RealPath)>,
    pub(super) pins: Vec<Pin>,
}

/// Find and hold every place that is given, and what is denied in one, under
/// each name it has. A denied place whose folder is not there becomes the first
/// name on its way that is not.
pub(super) fn hold(
    read: Vec<RealPath>,
    write: Vec<RealPath>,
    denied: Vec<(FsOp, RealPath)>,
    cancel: &Scope,
) -> Result<Held, Unstarted> {
    let mut pins = Vec::new();
    let mut there = |places: Vec<RealPath>| -> Result<Vec<RealPath>, Unstarted> {
        let mut there = Vec::new();
        for place in places {
            cancel.poll()?;
            if let Some(pin) = given(&place)? {
                pins.push(pin);
                there.push(place);
            }
        }
        Ok(there)
    };
    let (read, mut write) = (there(read)?, there(write)?);
    let mut named = Vec::new();
    for root in write.iter().filter(|place| place.is_root()) {
        for top in tops(root)? {
            named.push(top.real().clone());
            pins.push((top, None));
        }
    }
    write.extend(named);
    let mut found = BTreeSet::new();
    let mut pending: Vec<_> = (denied.into_iter())
        .map(|(op, place)| (op, place, false))
        .collect();
    // `linked`: Windows has just named a file there.
    while let Some((op, place, linked)) = pending.pop() {
        cancel.poll()?;
        let Some((folder, at)) = folder_of(&place)? else {
            continue;
        };
        let object = if at == place {
            entry(&folder, &at)?
        } else {
            None
        };
        if linked && object.is_none() {
            return Err(PlaceFailure::Moving(shown(place.as_path())).into());
        }
        if !found.insert((op, at.clone())) {
            continue;
        }
        let opened = read.iter().chain(&write).any(|p| p.contains_folded(&at));
        let mut itself = None;
        if let Some(object) = object {
            if !same_place(object.real(), &at)? {
                // `at` is a short name, which it has had since the grant.
                pending.push((op, object.real().clone(), false));
            }
            match object.trace().kind() {
                Some(Kind::Symlink) => pending.push((op, target(&at)?, false)),
                Some(Kind::Dir) if opened => {
                    itself = Some(pin(&object, object.real())?);
                }
                _ => {}
            }
            if op == FsOp::Read || write.iter().any(|w| w.overlaps_folded(&at)) {
                // As stored: a link beside `at` may have its key.
                let outside = |link: &RealPath| !at.contains(link);
                let links = links(object, cancel)?.into_iter().filter(outside);
                pending.extend(links.map(|link| (op, link, true)));
            }
        }
        if opened {
            pins.push((folder, itself));
        }
    }
    Ok(Held {
        read,
        write,
        denied: found.into_iter().collect(),
        pins,
    })
}

/// Hold `place`, which the grant opens; `None` where nothing is there. A file is
/// held as well as a folder, for another could be moved to its name.
fn given(place: &RealPath) -> Result<Option<Pin>, PlaceFailure> {
    let Some((folder, at)) = folder_of(place)? else {
        return Ok(None);
    };
    if place.is_root() {
        return Ok(Some((folder, None)));
    }
    if at != *place {
        return Ok(None);
    }
    match entry(&folder, place)? {
        None => Ok(None),
        Some(object) if object.trace().kind() == Some(Kind::Symlink) => {
            let at = shown(place.as_path());
            Err(PlaceFailure::Redirected {
                named: at.clone(),
                at,
            })
        }
        Some(object) => Ok(Some((folder, Some(pin(&object, place)?)))),
    }
}

/// The folders at the top of a drive. Windows takes a root given to write for
/// itself alone, without what lies in it, so these are named besides; but no link,
/// and none that the person may not enter.
fn tops(root: &RealPath) -> Result<Vec<Dir<Installing>>, PlaceFailure> {
    let Some((folder, _)) = given(root)? else {
        return Ok(Vec::new());
    };
    let names = folder.names().map_err(refusal(root))?;
    let entered = |name| root.child(&name).open_dir_nofollow(&TOKEN).ok().flatten();
    Ok(names.into_iter().filter_map(entered).collect())
}

/// Pin `object`, and see that it is still at `place`.
fn pin(object: &Located<Installing>, place: &RealPath) -> Result<File, PlaceFailure> {
    let pinned = object.pin().map_err(refusal(place))?;
    check(place, local_name(&pinned))?;
    Ok(pinned)
}

/// That what stands at `place` is on a local fixed volume, where Windows calls it
/// by the name that ral compares it by.
fn check(place: &RealPath, found: io::Result<Option<RealPath>>) -> Result<(), PlaceFailure> {
    match found.map_err(refusal(place))? {
        None => Err(PlaceFailure::NotLocal(shown(place.as_path()))),
        Some(found) if same_place(&found, place)? => Ok(()),
        Some(found) => Err(PlaceFailure::Renamed {
            named: shown(place.as_path()),
            found: shown(found.as_path()),
        }),
    }
}

/// Whether `a` and `b` are one name in the list, which Windows compares without
/// case. ral's own rules join more names, each of which the list would miss.
fn same_place(a: &RealPath, b: &RealPath) -> Result<bool, PlaceFailure> {
    let wide = |at| Ok(verbatim(at)?.encode_utf16().collect::<Vec<_>>());
    let (a, b) = (wide(a)?, wide(b)?);
    let len = |text: &[u16]| i32::try_from(text.len()).expect("a path is short");
    // SAFETY: two live buffers, each with its own length.
    let order = unsafe { CompareStringOrdinal(a.as_ptr(), len(&a), b.as_ptr(), len(&b), TRUE) };
    Ok(order == CSTR_EQUAL)
}

/// The deepest folder that is there on the way to `place`, held, and the place
/// that is next: `place` itself, or what is no folder there. A root is its own
/// folder; `None` where not even that is there.
fn folder_of(place: &RealPath) -> Result<Option<(Dir<Installing>, RealPath)>, PlaceFailure> {
    for at in std::iter::successors(Some(place.clone()), RealPath::parent) {
        let above = at.parent().unwrap_or_else(|| at.clone());
        let folder = above.open_dir_nofollow(&TOKEN).map_err(refusal(&above))?;
        if let Some(folder) = folder {
            check(&above, folder.local_name())?;
            return Ok(Some((folder, at)));
        }
    }
    Ok(None)
}

/// What is at `place`, whose folder is `folder`. A root is in none.
fn entry(
    folder: &Dir<Installing>,
    place: &RealPath,
) -> Result<Option<Located<Installing>>, PlaceFailure> {
    let name = place
        .parent()
        .and_then(|above| place.relative_to(&above)?.pop());
    name.map_or(Ok(None), |name| at_name(folder, &name))
}

/// What is at `name` in `folder`, a link as itself.
fn at_name(
    folder: &Dir<Installing>,
    name: &EntryName,
) -> Result<Option<Located<Installing>>, PlaceFailure> {
    match folder.locate(name, LeafMode::NoFollow) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        located => (located.map(Some)).map_err(refusal(&folder.real().child(name))),
    }
}

/// Where the link at `at` leads now.
fn target(at: &RealPath) -> Result<RealPath, PlaceFailure> {
    let spelled = LexicalPath::absolute(at.as_path()).expect("a position is absolute");
    let end = walk_lenient(&spelled, LeafMode::Follow).map_err(refusal(at))?;
    Ok(end.real().clone())
}

/// All names of each file that has several, in `object` or `object` itself.
fn links(object: Located<Installing>, cancel: &Scope) -> Result<Vec<RealPath>, Unstarted> {
    let (mut links, mut folders) = (Vec::new(), Vec::new());
    let mut visit = |object: Located<Installing>, folders: &mut Vec<_>| match object.into_dir() {
        Ok(folder) => {
            folders.push(folder);
            Ok(())
        }
        Err(file) => (file.link_names())
            .map(|names| links.extend(names))
            .map_err(refusal(file.real())),
    };
    visit(object, &mut folders)?;
    while let Some(folder) = folders.pop() {
        for name in folder.names().map_err(refusal(folder.real()))? {
            cancel.poll()?;
            // `None`: gone since it was listed.
            if let Some(object) = at_name(&folder, &name)? {
                visit(object, &mut folders)?;
            }
        }
    }
    Ok(links)
}

/// Why nothing can be said of `place`, or ral cannot hold it.
fn refusal(place: &RealPath) -> impl FnOnce(io::Error) -> PlaceFailure + use<> {
    let named = shown(place.as_path());
    move |error| {
        if let Some(link) = loop_trace(&error) {
            let at = shown(link.real().as_path());
            PlaceFailure::Redirected { named, at }
        } else if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) {
            PlaceFailure::Moving(named)
        } else {
            let cause = Box::new(crate::io::failure(&error));
            PlaceFailure::Unseen { at: named, cause }
        }
    }
}

impl From<PlaceFailure> for Unstarted {
    fn from(failure: PlaceFailure) -> Self {
        Self::Refused(refused(LaunchFailure::Place(failure)))
    }
}
