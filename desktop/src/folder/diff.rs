//! Diff review: each shared file's text, kept when sharing began, diffed against the file now.

use crate::folder::changes::{Change, Fingerprint, JobReport, fingerprint};
use crate::folder::manifest::{EntryKind, Manifest, Stop, epoch_ns, unfinished};
use crate::site::{Silent, site};
use exarch::card::Diff;
use ral_core::authority::policy::Ungoverned;
use ral_core::path::{Kind, LeafMode, descendant, spelled, walk_dir};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::time::SystemTime;
use ts_rs::TS;

/// The most text kept of one file.
const FILE_CAP: u64 = 512 * 1024;
/// The most text kept of one folder in all.
const FOLDER_CAP: u64 = 32 * 1024 * 1024;
/// The most text one report reads of the files now.
const REPORT_CAP: u64 = 8 * 1024 * 1024;
/// The coarsest file timestamp granularity in common use (FAT's two seconds).
const GRAIN_NS: u64 = 2_000_000_000;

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
    /// The files before it in the report changed more text than one report reads.
    Overflow,
    /// It could not be read, then or now.
    Unreadable,
}

/// A file's text, as a diff may use it.
pub(crate) type Text = Result<String, Undiffed>;

/// A folder's texts when sharing began, keyed as its manifest is: one for each file.
pub(crate) type Texts = BTreeMap<String, Text>;

/// What a diff was taken of: its change's path before the job, and the fingerprint of the file
/// now at its path, if any.
type Stamp = (String, Option<Fingerprint>);

/// A report's diffs, keyed by path now; each stamped where the next report may reuse it.
pub(crate) type Diffs = BTreeMap<String, (Option<Stamp>, Result<Diff, Undiffed>)>;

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
        texts.insert(
            key.clone(),
            take(root, key, *size, &mut room, Undiffed::Unkept),
        );
    }
    Ok(texts)
}

/// Each changed file of `report` that is a file before or after, keyed by its path now: the
/// diff from its text in `texts` to the file under `root`, as listed in `after`, a walk begun
/// at `began`. A diff in `last` taken of the same is reused, neither read nor diffed again.
pub(crate) fn diffs(
    report: &JobReport,
    texts: &Texts,
    after: &Manifest,
    began: SystemTime,
    root: &Path,
    mut last: Diffs,
) -> Diffs {
    let began = epoch_ns(Some(began));
    let mut room = REPORT_CAP;
    let review = |change: &Change| {
        let then = texts.get(change.key());
        let now = after.entries.get(change.shown()).and_then(fingerprint);
        if then.is_none() && now.is_none() {
            return None;
        }
        let stamp = (change.key().to_owned(), now);
        let reused = (last.remove(change.shown()))
            .and_then(|(was, diff)| (was.as_ref() == Some(&stamp)).then_some(diff));
        let old = then.map_or(Ok(""), |text| text.as_deref().map_err(|&why| why));
        let diff = old.and_then(|old| match (now, reused) {
            (None, Some(diff)) => diff,
            (None, None) => Ok(Diff::between(old, "")),
            (Some((size, _)), Some(diff)) => {
                afford(size, room, Undiffed::Overflow)?;
                room -= size;
                diff
            }
            (Some((size, _)), None) => {
                take(root, change.shown(), size, &mut room, Undiffed::Overflow)
                    .map(|new| Diff::between(old, &new))
            }
        });
        // A file modified within a timestamp's grain of the walk may change again, its
        // fingerprint unchanged.
        let lasting = !matches!(diff, Err(Undiffed::Overflow | Undiffed::Unreadable))
            && now.is_none_or(|(_, mtime)| mtime != 0 && mtime.saturating_add(GRAIN_NS) < began);
        Some((change.shown().to_owned(), (lasting.then_some(stamp), diff)))
    };
    report.changes.iter().filter_map(review).collect()
}

/// Whether `room` can pay for `size` listed bytes of text; `over` when it cannot.
fn afford(size: u64, room: u64, over: Undiffed) -> Result<(), Undiffed> {
    match size {
        size if size > FILE_CAP => Err(Undiffed::TooLarge),
        size if size > room => Err(over),
        _ => Ok(()),
    }
}

/// `key`'s text under `root`, listed at `size` bytes and paid for out of `room`; `over` when
/// `room` cannot pay.
fn take(root: &Path, key: &str, size: u64, room: &mut u64, over: Undiffed) -> Text {
    afford(size, *room, over)?;
    // The file may have grown since it was listed.
    let cap = (*room).min(FILE_CAP);
    let text = read(root, key, cap).map_err(|why| match why {
        Undiffed::TooLarge if cap < FILE_CAP => over,
        why => why,
    })?;
    *room -= u64::try_from(text.len()).expect("a text read under a u64 cap");
    Ok(text)
}

/// `key`'s text under `root`, at most `cap` bytes, reached name by name without following a link.
fn read(root: &Path, key: &str, cap: u64) -> Text {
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
        .and_then(|file| file.take(cap + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    if u64::try_from(bytes.len()).is_ok_and(|len| len > cap) {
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
    use std::time::Duration;

    fn walked(root: &Path) -> Manifest {
        Manifest::of_folder(root).expect("the folder reads")
    }

    /// The report's diffs since `before`, reusing `last`, as of a walk begun long after any write.
    fn reviewed(root: &Path, before: &Manifest, texts: &Texts, last: Diffs) -> Diffs {
        let after = walked(root);
        let report = job_report(before, &after);
        let began = SystemTime::now() + Duration::from_secs(60);
        diffs(&report, texts, &after, began, root, last)
    }

    fn counts(diffs: &Diffs, key: &str) -> (u32, u32) {
        let diff = diffs[key].1.as_ref().expect("a text diff");
        (diff.added, diff.removed)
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
        let diffs = reviewed(root, &before, &texts, Diffs::new());

        assert_eq!(counts(&diffs, "edited.txt"), (2, 1));
        assert_eq!(counts(&diffs, "gone.txt"), (0, 1));
        assert_eq!(counts(&diffs, "fresh.txt"), (1, 0));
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
        let diffs = reviewed(root, &before, &texts, Diffs::new());
        assert_eq!(diffs["image.bin"].1.as_ref().err(), Some(&Undiffed::Binary));
        assert_eq!(
            diffs["huge.txt"].1.as_ref().err(),
            Some(&Undiffed::TooLarge)
        );
    }

    #[test]
    fn text_past_the_room_is_withheld_as_over_it() {
        let dir = workshop("diff-room");
        let root = dir.path();
        std::fs::write(root.join("a.txt"), "12345").expect("fixture");
        let mut room = 4;
        assert_eq!(
            take(root, "a.txt", 5, &mut room, Undiffed::Overflow),
            Err(Undiffed::Overflow)
        );
        assert_eq!(room, 4, "a withheld text costs nothing");
        // Listed within the room, but grown past it since.
        assert_eq!(
            take(root, "a.txt", 3, &mut room, Undiffed::Overflow),
            Err(Undiffed::Overflow)
        );
        let mut room = 5;
        assert_eq!(
            take(root, "a.txt", 5, &mut room, Undiffed::Overflow).as_deref(),
            Ok("12345")
        );
        assert_eq!(room, 0);
    }

    #[test]
    fn a_settled_file_unchanged_since_the_last_report_keeps_its_diff() {
        let dir = workshop("diff-reuse");
        let root = dir.path();
        let path = root.join("notes.txt");
        std::fs::write(&path, "one\n").expect("fixture");
        let before = walked(root);
        let texts = keep(root, &before, &Stop::default(), "Exarch").expect("texts kept");
        std::fs::write(&path, "two\n").expect("edit");
        let first = reviewed(root, &before, &texts, Diffs::new());
        assert_eq!(counts(&first, "notes.txt"), (1, 1));

        // Same size and timestamp, other text: only a reused diff still says `two`.
        let stamp = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .expect("a timestamp");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open");
        std::io::Write::write_all(&mut &file, b"one\n").expect("rewrite");
        file.set_modified(stamp).expect("restore the timestamp");
        let again = reviewed(root, &before, &texts, first);
        assert_eq!(counts(&again, "notes.txt"), (1, 1), "reused, not re-read");
        assert!(again["notes.txt"].0.is_some());

        let fresh = reviewed(root, &before, &texts, Diffs::new());
        assert_eq!(counts(&fresh, "notes.txt"), (0, 0), "read afresh");
    }

    #[test]
    fn a_file_modified_within_a_grain_of_the_walk_is_not_reused() {
        let dir = workshop("diff-racy");
        let root = dir.path();
        std::fs::write(root.join("notes.txt"), "one\n").expect("fixture");
        let before = walked(root);
        let texts = keep(root, &before, &Stop::default(), "Exarch").expect("texts kept");
        std::fs::write(root.join("notes.txt"), "two\n").expect("edit");
        let after = walked(root);
        let report = job_report(&before, &after);
        let diffs = diffs(
            &report,
            &texts,
            &after,
            SystemTime::now(),
            root,
            Diffs::new(),
        );
        assert_eq!(diffs["notes.txt"].0, None);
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
