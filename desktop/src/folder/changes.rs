//! Stat-only changes distinguish evidence of modification from a timestamp-only touch.

use crate::folder::diff::Diffs;
use crate::folder::manifest::{EntryKind, Manifest, merge_unread};
use ral_core::path::key_within;
use std::collections::BTreeMap;
use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    Created {
        path: String,
        now: EntryKind,
    },
    Modified {
        path: String,
        now: EntryKind,
    },
    /// Only the timestamp differs; file contents are unknown.
    Touched {
        path: String,
    },
    Deleted {
        path: String,
        folder: bool,
    },
    /// Files paired by equal size and nanosecond mtime.
    Renamed {
        from: String,
        to: String,
    },
}

impl Change {
    /// Its path before the job.
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Created { path, .. }
            | Self::Modified { path, .. }
            | Self::Touched { path }
            | Self::Deleted { path, .. } => path,
            Self::Renamed { from, .. } => from,
        }
    }

    /// Its path now: a rename's destination.
    pub(crate) fn shown(&self) -> &str {
        match self {
            Self::Renamed { to, .. } => to,
            Self::Created { path, .. }
            | Self::Modified { path, .. }
            | Self::Touched { path }
            | Self::Deleted { path, .. } => path,
        }
    }

    pub(crate) fn leaves_file(&self) -> bool {
        match self {
            Self::Created { now, .. } | Self::Modified { now, .. } => {
                matches!(now, EntryKind::File { .. })
            }
            Self::Touched { .. } | Self::Renamed { .. } => true,
            Self::Deleted { .. } => false,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct JobReport {
    pub(crate) changes: Vec<Change>,
    pub(crate) unreadable: Vec<String>,
    /// Under diff review, each changed file's diff, keyed by its path now; else empty.
    pub(crate) diffs: Diffs,
}

/// A file's size and modification time.
pub(crate) type Fingerprint = (u64, u64);

pub(crate) fn fingerprint(kind: &EntryKind) -> Option<Fingerprint> {
    match kind {
        EntryKind::File { size, mtime_ns, .. } => Some((*size, *mtime_ns)),
        EntryKind::Folder | EntryKind::Link { .. } => None,
    }
}

/// Suppress unread paths; pair fingerprints unless both sides have multiple candidates.
#[must_use]
pub(crate) fn job_report(before: &Manifest, after: &Manifest) -> JobReport {
    let unreadable = merge_unread(&before.unread, &after.unread);

    let mut changes = Vec::new();
    let mut deleted: Vec<(&str, &EntryKind)> = Vec::new();
    let mut created: Vec<(&str, &EntryKind)> = Vec::new();

    for (path, kind) in &before.entries {
        if unreadable.iter().any(|root| key_within(path, root)) {
            continue;
        }
        match after.entries.get(path) {
            None => deleted.push((path, kind)),
            Some(now) if !now.same_as(kind) => {
                changes.push(Change::Modified {
                    path: path.clone(),
                    now: now.clone(),
                });
            }
            Some(now) if fingerprint(now) != fingerprint(kind) => {
                changes.push(Change::Touched { path: path.clone() });
            }
            Some(_) => {}
        }
    }
    for (path, kind) in &after.entries {
        if !before.entries.contains_key(path)
            && !unreadable.iter().any(|root| key_within(path, root))
        {
            created.push((path, kind));
        }
    }

    let mut unclaimed: BTreeMap<Fingerprint, VecDeque<usize>> = BTreeMap::new();
    for (i, (_, kind)) in created.iter().enumerate() {
        if let Some(print) = fingerprint(kind) {
            unclaimed.entry(print).or_default().push_back(i);
        }
    }
    // Count before consuming deleted: ambiguity on both sides forbids pairing.
    let mut deleted_counts: BTreeMap<Fingerprint, usize> = BTreeMap::new();
    for (_, kind) in &deleted {
        if let Some(print) = fingerprint(kind) {
            *deleted_counts.entry(print).or_default() += 1;
        }
    }

    let mut renamed_to = vec![false; created.len()];
    for (path, kind) in deleted {
        if let Some(print) = fingerprint(kind)
            && !(deleted_counts.get(&print).is_some_and(|&n| n > 1)
                && unclaimed.get(&print).is_some_and(|q| q.len() > 1))
            && let Some(i) = unclaimed.get_mut(&print).and_then(VecDeque::pop_front)
        {
            renamed_to[i] = true;
            changes.push(Change::Renamed {
                from: path.to_string(),
                to: created[i].0.to_string(),
            });
            continue;
        }
        changes.push(Change::Deleted {
            path: path.to_string(),
            folder: matches!(kind, EntryKind::Folder),
        });
    }
    for (i, (path, kind)) in created.iter().enumerate() {
        if !renamed_to[i] {
            changes.push(Change::Created {
                path: (*path).to_string(),
                now: (*kind).clone(),
            });
        }
    }

    changes.sort_by(|a, b| a.key().cmp(b.key()));
    JobReport {
        changes,
        unreadable,
        diffs: Diffs::new(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::workshop;

    fn file(size: u64, mtime_ns: u64) -> EntryKind {
        EntryKind::File {
            size,
            mtime_ns,
            mode: 0o644,
        }
    }

    fn manifest(entries: &[(&str, EntryKind)]) -> Manifest {
        Manifest {
            entries: entries
                .iter()
                .map(|(path, kind)| ((*path).to_string(), kind.clone()))
                .collect(),
            unread: Vec::new(),
        }
    }

    fn created(path: &str, now: EntryKind) -> Change {
        let path = path.into();
        Change::Created { path, now }
    }

    fn modified(path: &str, now: EntryKind) -> Change {
        let path = path.into();
        Change::Modified { path, now }
    }

    fn deleted(path: &str) -> Change {
        Change::Deleted {
            path: path.into(),
            folder: false,
        }
    }

    fn renamed(from: &str, to: &str) -> Change {
        Change::Renamed {
            from: from.into(),
            to: to.into(),
        }
    }

    #[test]
    fn every_kind_of_change_is_told_apart() {
        let link = EntryKind::Link {
            target: "elsewhere".into(),
        };
        let run = |mode| EntryKind::File {
            size: 4,
            mtime_ns: 100,
            mode,
        };
        let folder = EntryKind::Folder;
        let before = manifest(&[
            ("edited", file(3, 100)),
            ("gone", file(12, 100)),
            ("kept", file(4, 100)),
            ("run.sh", run(0o644)),
            ("stamped", file(4, 100)),
            ("was-a-file", file(3, 100)),
        ]);
        let after = manifest(&[
            ("edited", file(9, 200)),
            ("fresh", folder.clone()),
            ("kept", file(4, 100)),
            ("run.sh", run(0o755)),
            ("shortcut", link.clone()),
            ("stamped", file(4, 200)),
            ("was-a-file", folder.clone()),
        ]);
        let report = job_report(&before, &after);
        let stamped = Change::Touched {
            path: "stamped".into(),
        };
        let leaves_file = [true, false, false, true, false, true, false];
        let changes = [
            modified("edited", file(9, 200)),
            created("fresh", folder.clone()),
            deleted("gone"),
            modified("run.sh", run(0o755)),
            created("shortcut", link),
            stamped,
            modified("was-a-file", folder),
        ];
        assert_eq!(report.changes, changes);
        assert_eq!(changes.map(|change| change.leaves_file()), leaves_file);
    }

    /// A deletion pairs with the first creation of its size and time, unless
    /// several of each match and nothing says which went where.
    #[test]
    fn a_file_moved_elsewhere_reads_as_a_rename() {
        let entry = file(8, 500);
        for (before, after, changes) in [
            (&["a/x"][..], &["b/x"][..], vec![renamed("a/x", "b/x")]),
            (
                &["a/x"],
                &["b/x", "c/x"],
                vec![renamed("a/x", "b/x"), created("c/x", entry.clone())],
            ),
            (
                &["a/x", "b/x"],
                &["c/x"],
                vec![renamed("a/x", "c/x"), deleted("b/x")],
            ),
            (
                &["a/x", "b/x"],
                &["c/x", "d/x"],
                vec![
                    deleted("a/x"),
                    deleted("b/x"),
                    created("c/x", entry.clone()),
                    created("d/x", entry.clone()),
                ],
            ),
        ] {
            let held = |paths: &[&'static str]| {
                let entries: Vec<_> = paths.iter().map(|path| (*path, entry.clone())).collect();
                manifest(&entries)
            };
            assert_eq!(job_report(&held(before), &held(after)).changes, changes);
        }
        let old = manifest(&[("old/a", file(9, 1_234))]);
        let new = manifest(&[("new/a", file(9, 9_999))]);
        let rewritten = [created("new/a", file(9, 9_999)), deleted("old/a")];
        assert_eq!(job_report(&old, &new).changes, rewritten);
    }

    #[test]
    fn what_one_walk_could_not_read_makes_no_change() {
        let blind = |kept| Manifest {
            unread: vec!["scans".into()],
            ..manifest(&[("kept", kept)])
        };
        let sighted = |kept| {
            manifest(&[
                ("kept", kept),
                ("scans", EntryKind::Folder),
                ("scans/photo.jpg", file(7, 100)),
            ])
        };
        let (old, new) = (file(4, 100), file(9, 200));
        for (before, after) in [
            (blind(old.clone()), sighted(new.clone())),
            (sighted(old), blind(new.clone())),
        ] {
            let changes = job_report(&before, &after).changes;
            assert_eq!(changes, [modified("kept", new.clone())]);
        }
    }

    #[test]
    fn what_neither_walk_could_read_is_named_in_the_report() {
        let dir = workshop("report-unreadable");
        let folder = dir.path();
        let mut before = Manifest::of_folder(folder).expect("baseline");
        before.unread = vec!["scans".to_string()];
        let mut after = Manifest::of_folder(folder).expect("closing walk");
        after.unread = vec!["scans/2026".to_string()];

        let report = job_report(&before, &after);
        assert_eq!(report.unreadable, vec!["scans".to_string()]);
    }
}
