//! Diff review: each shared file's text, kept when sharing began, diffed against the file now.

use crate::folder::changes::JobReport;
use crate::folder::manifest::{EntryKind, Manifest, Stop, unfinished};
use crate::site::{Silent, site};
use exarch::card::Diff;
use ral_core::authority::policy::Ungoverned;
use ral_core::path::{Kind, LeafMode, descendant, spelled, walk_dir};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use ts_rs::TS;

/// The most text kept of one file.
const FILE_CAP: u64 = 512 * 1024;
/// The most text kept of one folder in all.
const FOLDER_CAP: u64 = 32 * 1024 * 1024;

/// Why a changed file shows no diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Undiffed {
    /// It is not UTF-8 text, then or now.
    Binary,
    /// It is over the per-file cap, then or now.
    TooLarge,
    /// The folder held more text when sharing began than is kept for review.
    Unkept,
    /// It could not be read, then or now.
    Unreadable,
}

/// A file's text, as a diff may use it.
pub(crate) type Text = Result<String, Undiffed>;

/// A folder's texts when sharing began, keyed as its manifest is.
pub(crate) type Texts = BTreeMap<String, Text>;

/// Each file of `manifest` under `root`, in key order, until the folder's room is spent.
pub(crate) fn keep(
    root: &Path,
    manifest: &Manifest,
    stop: &Stop,
    product_name: &str,
) -> Result<Texts, String> {
    let mut room = FOLDER_CAP;
    let mut texts = Texts::new();
    for (key, kind) in &manifest.entries {
        let EntryKind::File { size, .. } = kind else {
            continue;
        };
        if stop.is_stopped() {
            return Err(unfinished(product_name));
        }
        let text = match *size {
            size if size > FILE_CAP => Err(Undiffed::TooLarge),
            size if size > room => Err(Undiffed::Unkept),
            _ => read(root, key),
        };
        // The file may have grown since it was listed.
        let text = text.and_then(|text| {
            let left = u64::try_from(text.len())
                .ok()
                .and_then(|len| room.checked_sub(len));
            room = left.ok_or(Undiffed::Unkept)?;
            Ok(text)
        });
        texts.insert(key.clone(), text);
    }
    Ok(texts)
}

/// Each changed file of `report` that is a file before or after, keyed by its path now: the
/// diff from its text in `texts`, kept by [`keep`] over `baseline`, to the file under `root`.
pub(crate) fn diffs(
    report: &JobReport,
    baseline: &Manifest,
    texts: &Texts,
    root: &Path,
) -> BTreeMap<String, Result<Diff, Undiffed>> {
    report
        .changes
        .iter()
        .filter_map(|change| {
            let was_file = matches!(
                baseline.entries.get(change.key()),
                Some(EntryKind::File { .. })
            );
            let is_file = change.leaves_file();
            (was_file || is_file).then(|| {
                let old = if was_file {
                    texts
                        .get(change.key())
                        .map_or(Err(Undiffed::Unkept), |text| {
                            text.as_deref().map_err(|&why| why)
                        })
                } else {
                    Ok("")
                };
                let new = if is_file {
                    read(root, change.shown())
                } else {
                    Ok(String::new())
                };
                let diff = old.and_then(|old| new.map(|new| Diff::between(old, &new)));
                (change.shown().to_owned(), diff)
            })
        })
        .collect()
}

/// `key`'s text under `root`, reached name by name without following a link.
fn read(root: &Path, key: &str) -> Text {
    fn unreadable<E>(_: E) -> Undiffed {
        Undiffed::Unreadable
    }
    let names = descendant(key).map_err(unreadable)?;
    let (last, above) = names.split_last().ok_or(Undiffed::Unreadable)?;
    let held = walk_dir(&spelled(root).map_err(unreadable)?).map_err(unreadable)?;
    let dir = above
        .iter()
        .try_fold(held, |dir, name| {
            site!(Silent::DiffReview, Ungoverned::read(dir)).open_dir(name)
        })
        .map_err(unreadable)?;
    let entry = site!(Silent::DiffReview, Ungoverned::read(dir))
        .locate(last, LeafMode::NoFollow)
        .map_err(unreadable)?;
    let entry = site!(Silent::DiffReview, Ungoverned::read(entry));
    if entry.stat().is_none_or(|stat| stat.kind != Kind::File) {
        return Err(Undiffed::Unreadable);
    }
    let mut bytes = Vec::new();
    entry
        .read()
        .and_then(|file| file.take(FILE_CAP + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    if u64::try_from(bytes.len()).is_ok_and(|len| len > FILE_CAP) {
        return Err(Undiffed::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| Undiffed::Binary)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::folder::changes::job_report;
    use crate::test_fixture::workshop;

    fn walked(root: &Path) -> Manifest {
        Manifest::of_folder(root).expect("the folder reads")
    }

    #[test]
    fn a_changed_text_file_is_diffed_from_sharing_to_now() {
        let dir = workshop("diff-text");
        let root = dir.path();
        std::fs::write(root.join("kept.txt"), "same\n").expect("fixture");
        std::fs::write(root.join("edited.txt"), "one\ntwo\n").expect("fixture");
        std::fs::write(root.join("gone.txt"), "bye\n").expect("fixture");
        let before = walked(root);
        let texts = keep(root, &before, &Stop::default(), "Exarch").expect("texts kept");

        std::fs::write(root.join("edited.txt"), "one\nthree\nfour\n").expect("edit");
        std::fs::remove_file(root.join("gone.txt")).expect("delete");
        std::fs::write(root.join("fresh.txt"), "hello\n").expect("create");
        let report = job_report(&before, &walked(root));
        let diffs = diffs(&report, &before, &texts, root);

        let counts = |key: &str| {
            let diff = diffs[key].as_ref().expect("a text diff");
            (diff.added, diff.removed)
        };
        assert_eq!(counts("edited.txt"), (2, 1));
        assert_eq!(counts("gone.txt"), (0, 1));
        assert_eq!(counts("fresh.txt"), (1, 0));
        assert!(
            !diffs.contains_key("kept.txt"),
            "an unchanged file is not in the report"
        );
    }

    #[test]
    fn a_binary_or_oversized_file_says_why_it_shows_no_diff() {
        let dir = workshop("diff-markers");
        let root = dir.path();
        std::fs::write(root.join("image.bin"), [0xff, 0xfe, 0x00]).expect("fixture");
        let huge = usize::try_from(FILE_CAP).expect("the cap fits") + 1;
        std::fs::write(root.join("huge.txt"), "x".repeat(huge)).expect("fixture");
        let before = walked(root);
        let texts = keep(root, &before, &Stop::default(), "Exarch").expect("texts kept");
        assert_eq!(texts["image.bin"], Err(Undiffed::Binary));
        assert_eq!(texts["huge.txt"], Err(Undiffed::TooLarge));

        std::fs::write(root.join("image.bin"), [0xff, 0x00]).expect("edit");
        std::fs::write(root.join("huge.txt"), "small\n").expect("edit");
        let report = job_report(&before, &walked(root));
        let diffs = diffs(&report, &before, &texts, root);
        assert_eq!(diffs["image.bin"].as_ref().err(), Some(&Undiffed::Binary));
        assert_eq!(diffs["huge.txt"].as_ref().err(), Some(&Undiffed::TooLarge));
    }

    #[test]
    fn a_stopped_keeping_accounts_for_nothing() {
        let dir = workshop("diff-stopped");
        std::fs::write(dir.path().join("a.txt"), "a\n").expect("fixture");
        let stop = Stop::default();
        stop.stop();
        let why = keep(dir.path(), &walked(dir.path()), &stop, "Exarch")
            .expect_err("a stopped keeping is an error");
        assert!(why.contains("stopped reading"), "{why}");
    }
}
