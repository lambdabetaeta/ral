//! Split Windows allowances at strictly nested exclusions: an inherited
//! capability ACE cannot be revoked for a subtree. Carved directories get
//! non-inheritable listing and traversal; only existing, permitted entries
//! get subtree grants. Omit links and nondirectories containing an exclusion.
//! The backend rejects allowances at or inside an exclusion.
//!
//! Carve frozen real paths through held directories and check each opened
//! entry by position and identity.

use crate::authority::sandbox::TOKEN;
use crate::fact::{CarveStep, ProjectionFailure};
use crate::path::{
    Depth, Dir, Excluded, Installing, Kind, LeafMode, Located, RealPath, Subject, Walked, shown,
};
use std::io;

/// Refuse the launch if an exclusion-bearing directory cannot be held or listed.
fn unlisted(at: &RealPath, step: CarveStep, e: &io::Error) -> ProjectionFailure {
    ProjectionFailure::Carve {
        path: shown(at.as_path()),
        step,
        cause: Box::new(crate::io::failure(e)),
    }
}

fn entries(dir: &Dir<Installing>) -> Result<Vec<Located<Installing>>, ProjectionFailure> {
    dir.read_dir()
        .map_err(|e| unlisted(dir.real(), CarveStep::ListDirectory, &e))?
        .map(|entry| {
            dir.locate(entry.name(), LeafMode::NoFollow)
                .map_err(|e| unlisted(&entry.real(), CarveStep::LocateEntry, &e))
        })
        .collect()
}

/// The allowances as granted, once carved.
#[derive(Default)]
pub(crate) struct Carving {
    /// Granted with everything beneath them.
    pub(crate) whole: Vec<RealPath>,
    /// Examined entries granted whole.
    pub(crate) held: Vec<Located<Installing>>,
    /// Carved directories: their entries' names are visible, and nothing in
    /// them is reached through them.
    pub(crate) entries: Vec<Dir<Installing>>,
}

/// Carve every exclusion out of `allowances`, listing a directory only where
/// an exclusion lies strictly beneath it.
///
/// # Errors
/// A directory that cannot be held or listed ends the plan.
pub(crate) fn carve(
    allowances: &[RealPath],
    exclusions: &[&Excluded],
) -> Result<Carving, ProjectionFailure> {
    let positions: Vec<_> = exclusions.iter().map(|e| e.followed().real()).collect();
    let mut carving = Carving::default();
    for allowance in allowances {
        if positions.iter().any(|e| e.contains_folded(allowance)) {
            // Equal to an exclusion, or inside one: the backend's refusal.
            carving.whole.push(allowance.clone());
            continue;
        }
        let beneath = |dir: &RealPath| positions.iter().any(|e| dir.contains_folded(e));
        if !beneath(allowance) {
            carving.whole.push(allowance.clone());
            continue;
        }
        // Skip absent and nondirectory entries containing an exclusion.
        let held = allowance
            .open_dir_nofollow(&TOKEN)
            .map_err(|e| unlisted(allowance, CarveStep::OpenDirectory, &e))?;
        let mut pending: Vec<_> = held.into_iter().collect();
        while let Some(dir) = pending.pop() {
            for entry in entries(&dir)? {
                if exclusions.iter().any(|e| {
                    e.matches(Subject::Access(entry.trace()), Depth::Within)
                        .is_some()
                }) {
                    continue;
                }
                let beneath = beneath(entry.real());
                match entry.into_dir() {
                    Ok(dir) if beneath => pending.push(dir),
                    Ok(dir) => carving.held.push(dir.into_located()),
                    Err(entry)
                        if !beneath
                            && matches!(entry.trace().kind(), Some(Kind::File | Kind::Other)) =>
                    {
                        carving.held.push(entry);
                    }
                    _ => {}
                }
            }
            carving.entries.push(dir);
        }
    }
    Ok(carving)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
