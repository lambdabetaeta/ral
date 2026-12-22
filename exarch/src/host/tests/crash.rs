//! A cut is a closed protocol message, not a line of subprocess output.

#![cfg(unix)]

mod driver;

use self::driver::{Action, Child, Fixture};
use crate::app::RunLock;
use crate::crash::{Point, SIDECAR};
use crate::record::{
    AgentId, Cause, Control, Cursor, Decision, Forensic, Life, Line, RECORD, Record, Recorded,
    SeedKind, Sender, Status, ToolResult, Transcript, read_last_line, recover,
};
use ral_core::own::OwnDir;
use ral_core::path::{Kind, Visibility};
use std::io::Read as _;

const ROOT: AgentId = AgentId::new(0);
const FRESH: &str = "run";
const POST: &str = "remember this pending post";
const SEED: &str = "resume this run";
const LATER: &str = "appended after capture";

/// A sibling test's `fork` may still hold our just-closed lock descriptor
/// until its `exec`, so a refusal is retried briefly.
fn lock_existing(run: &OwnDir) -> RunLock {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match RunLock::try_existing(run) {
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            locked => return locked.unwrap(),
        }
    }
}

fn scan(run: &OwnDir) -> recover::ValidatedTree {
    let _lock = lock_existing(run);
    recover::scan(run.open_update(RECORD).unwrap(), run)
        .unwrap_or_else(|error| panic!("cannot scan {run}: {error}"))
}

fn records(tree: &recover::ValidatedTree) -> Vec<Record> {
    tree.snapshot(ROOT)
        .unwrap()
        .records()
        .unwrap()
        .map(|row| row.map(Recorded::into_value).unwrap())
        .collect()
}

fn cut(fixture: &Fixture, name: &str, action: Action, point: Point, power_loss: bool) {
    let mut child = Child::start(fixture, name, action, Some(point), power_loss);
    child.reached(point);
    child.kill();
}

fn finish(fixture: &Fixture, name: &str, action: Action) {
    Child::start(fixture, name, action, None, false).finish();
}

#[test]
fn scripted_child() {
    driver::scripted_child();
}

#[test]
fn releases_a_staged_founder_and_recovers_a_published_founder_after_sigkill() {
    let fixture = Fixture::new();
    let run = fixture.make_run(FRESH);
    let mut child = Child::start(
        &fixture,
        FRESH,
        Action::Fresh,
        Some(Point::FoundStaged),
        true,
    );
    child.reached(Point::FoundStaged);
    assert!(run.try_stat(RECORD).unwrap().is_none());
    assert!(run.try_stat(SIDECAR).unwrap().is_none());
    child.release();
    child.finish();
    let founded = scan(&run);
    assert_eq!(founded.replay.written().commit, 1);
    assert_eq!(certified(&run), founded.replay.written());

    let run = fixture.make_run("published");
    cut(
        &fixture,
        "published",
        Action::Fresh,
        Point::FoundPublished,
        true,
    );
    let published = scan(&run);
    assert_eq!(published.replay.written().commit, 1);
    assert!(run.try_stat(SIDECAR).unwrap().is_none());
    finish(&fixture, "published", Action::Rest);
    let resumed = scan(&run);
    assert_eq!(
        resumed.replay.written().commit,
        published.replay.written().commit + 1
    );
    assert_eq!(resumed.replay.control(ROOT).mail().life(), Life::Idle);
    finish(&fixture, "published", Action::Rest);
    assert_eq!(
        scan(&run).replay.written(),
        resumed.replay.written(),
        "the opening is not repeated"
    );
}

#[test]
fn a_founding_prompt_is_published_with_its_founding_line_or_not_at_all() {
    let fixture = Fixture::new();
    let staged = fixture.make_run(FRESH);
    cut(
        &fixture,
        FRESH,
        Action::RetrySource,
        Point::FoundStaged,
        false,
    );
    assert!(staged.try_stat(RECORD).unwrap().is_none());

    let run = fixture.make_run("published");
    cut(
        &fixture,
        "published",
        Action::RetrySource,
        Point::FoundPublished,
        false,
    );
    let tree = scan(&run);
    assert_eq!(tree.replay.written().commit, 2);
    assert_eq!(
        tree.replay
            .control(ROOT)
            .mail()
            .pending()
            .map(|(_, post)| (&post.sender, post.text.as_str()))
            .collect::<Vec<_>>(),
        [(&Sender::Seed(SeedKind::Prompt), POST)]
    );
}

#[test]
fn kill_during_scratch_binding_leaves_an_unpublished_run() {
    let fixture = Fixture::new();
    let run = fixture.make_run(FRESH);
    cut(&fixture, FRESH, Action::Fresh, Point::ScratchBound, true);
    assert!(run.try_stat("scratch").unwrap().is_some());
    assert!(run.try_stat(RECORD).unwrap().is_none());
    assert!(run.try_stat(SIDECAR).unwrap().is_none());
    drop(lock_existing(&run)); // SIGKILL releases the run lock
}

#[test]
fn power_loss_drops_or_tears_only_an_uncertified_post() {
    let fixture = Fixture::new();
    let run = fixture.make_run(FRESH);
    cut(&fixture, FRESH, Action::Post, Point::PostCommitted, true);
    let full = scan(&run);
    let end = certified(&run);
    let bytes = run.read(RECORD).unwrap();
    assert_eq!(full.replay.written().commit, end.commit + 1);
    assert_eq!(
        full.replay
            .control(ROOT)
            .mail()
            .pending()
            .next()
            .unwrap()
            .1
            .text,
        POST
    );

    let kept = usize::try_from(end.end).unwrap();
    let torn = bytes.len() - 1;
    assert!(torn > kept && bytes[torn] == b'\n');
    let prefix = copy_run(&fixture, "prefix", &run, &bytes[..kept]);
    let tear = copy_run(&fixture, "tear", &run, &bytes[..torn]);
    assert_eq!(scan(&prefix).replay.written(), end);
    assert_eq!(scan(&tear).tear, Some((end.end, torn as u64)));
    assert_eq!(scan(&tear).replay.written(), end);
    let mut held = tear.open(RECORD).unwrap();
    for name in ["prefix", "tear"] {
        finish(&fixture, name, Action::Rest);
    }
    let mut seen = Vec::new();
    held.read_to_end(&mut seen).unwrap();
    assert_eq!(
        seen,
        tear.read(RECORD).unwrap(),
        "the tear is cut from the file itself, not from a replacement"
    );
    assert!(tear.try_stat("record.jsonl.crash").unwrap().is_none());
    let clean = scan(&prefix);
    let recovered = scan(&tear);
    assert_eq!(
        clean.replay.written().commit,
        end.commit + 1,
        "one recovery opening"
    );
    assert_eq!(recovered.replay.written(), clean.replay.written());
    assert_eq!(facts(&recovered), facts(&clean));
    assert!(
        recovered
            .replay
            .control(ROOT)
            .mail()
            .pending()
            .next()
            .is_none()
    );
    assert_eq!(recovered.tear, None);
    assert!(tear.read(RECORD).unwrap().starts_with(&bytes[..kept]));
    assert_eq!(
        run.read(RECORD).unwrap(),
        bytes,
        "editing images must not alter the source"
    );
}

#[test]
fn sidecar_marks_the_capture_not_the_bytes_appended_during_sync() {
    let fixture = Fixture::new();
    let run = fixture.make_run(FRESH);
    Child::start(&fixture, FRESH, Action::Captured, None, true).finish();
    let full = scan(&run);
    let capture = certifications(&run)
        .into_iter()
        .find(|cursor| cursor.commit == 2)
        .expect("the sync marked its capture: founding and the interactive post");
    assert_eq!(full.replay.written().commit, 3);
    assert!(full.replay.written().end > capture.end);
    assert!(
        matches!(records(&full).last(), Some(Record::Forensic(Forensic::SystemNote { text })) if text == LATER)
    );
}

#[test]
fn a_lent_but_untaken_seed_is_imported_not_dispatched_on_unseeded_resume() {
    let fixture = Fixture::new();
    let run = fixture.make_run(FRESH);
    cut(&fixture, FRESH, Action::Batch, Point::TakeLent, true);
    let crashed = scan(&run);
    let mail = crashed.replay.control(ROOT).mail();
    let [(seed, post)] = mail.pending().collect::<Vec<_>>()[..] else {
        panic!("the certified seed must still be pending")
    };
    assert_eq!(post.sender, Sender::Seed(SeedKind::Prompt));
    assert_eq!(crashed.replay.written(), certified(&run));
    assert!(
        !records(&crashed)
            .iter()
            .any(|row| matches!(row, Record::Control(Control::Taken { .. })))
    );
    finish(&fixture, FRESH, Action::Rest);
    let recovered = scan(&run);
    assert!(records(&recovered).iter().any(|row| matches!(row,
        Record::Control(Control::SessionResumed { interrupted: true, imported }) if imported == &[seed]
    )));
    assert!(
        !records(&recovered)
            .iter()
            .any(|row| matches!(row, Record::Control(Control::Taken { .. })))
    );
}

#[test]
fn sigterm_forwarded_while_dispatch_is_parked_and_sigkill_recover_the_same_debt() {
    let fixture = Fixture::new();
    let kill = fixture.make_run(FRESH);
    let term = fixture.make_run("terminated");
    cut(&fixture, FRESH, Action::Batch, Point::DispatchSynced, true);
    let mut child = Child::start(
        &fixture,
        "terminated",
        Action::Term,
        Some(Point::DispatchSynced),
        true,
    );
    child.reached(Point::DispatchSynced);
    child.terminate_and_release();
    child.finish();
    for (name, run) in [(FRESH, &kill), ("terminated", &term)] {
        assert_eq!(scan(run).replay.written(), certified(run));
        finish(&fixture, name, Action::Rest);
    }
    let killed = scan(&kill);
    let terminated = scan(&term);
    let results = tool_results(&killed);
    assert_eq!(results, tool_results(&terminated));
    assert_eq!(
        results
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["first", "second", "third"]
    );
    assert!(
        results[0]
            .content
            .contains("after this call was dispatched"),
        "{results:?}"
    );
    assert!(
        results[0].content.contains("recorded no effect"),
        "{results:?}"
    );
    for result in &results[1..] {
        assert!(
            result.content.contains("before this call ran"),
            "{result:?}"
        );
    }
    for tree in [&killed, &terminated] {
        assert_eq!(tree.replay.control(ROOT).mail().life(), Life::Interrupted);
        assert_eq!(dispatches(tree), ["first"]);
        assert!(
            !records(tree)
                .iter()
                .any(|row| matches!(row, Record::Control(Control::Status { .. }))),
            "recovery never pays a root's seed"
        );
    }
}

#[test]
fn a_mid_batch_cut_keeps_the_complete_call_and_distinguishes_the_dispatched_one() {
    let fixture = Fixture::new();
    for (index, point) in [Point::BatchResult1, Point::BatchCall2Started]
        .into_iter()
        .enumerate()
    {
        let name = &format!("batch-{index}");
        let run = fixture.make_run(name);
        let action = if point == Point::BatchCall2Started {
            Action::DressedBatch
        } else {
            Action::Batch
        };
        cut(&fixture, name, action, point, false);
        finish(&fixture, name, Action::Rest);
        let tree = scan(&run);
        let results = tool_results(&tree);
        assert_eq!(
            results
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "second", "third"]
        );
        assert!(
            results[0].content.contains("first-answer"),
            "{point:?}: {results:?}"
        );
        assert!(
            results[2].content.contains("before this call ran"),
            "{point:?}: {results:?}"
        );
        let (expected_ids, explanation): (&[&str], _) = match point {
            Point::BatchResult1 => (&["first"], "before this call ran"),
            Point::BatchCall2Started => (&["first", "second"], "after this call was dispatched"),
            _ => unreachable!(),
        };
        assert_eq!(dispatches(&tree), expected_ids);
        assert!(
            results[1].content.contains(explanation),
            "{point:?}: {results:?}"
        );
    }
}

#[test]
fn retries_at_truncation_and_after_the_sync_preserve_recovered_facts() {
    let fixture = Fixture::new();
    let source = fixture.make_run(FRESH);
    cut(
        &fixture,
        FRESH,
        Action::RetrySource,
        Point::PostCommitted,
        true,
    );
    let offset = certified(&source).end;
    let full = source.read(RECORD).unwrap();
    let end = full.len() - 1;
    let start = usize::try_from(offset).unwrap();
    assert!(start < end && full[end] == b'\n');
    let bytes = &full[..end];
    let baseline = copy_run(&fixture, "baseline", &source, bytes);
    finish(&fixture, "baseline", Action::Resume);
    let expected = scan(&baseline);
    let expected_facts = facts(&expected);
    let expected_mail = expected.replay.control(ROOT).mail();
    let [(seed, post)] = expected_mail.pending().collect::<Vec<_>>()[..] else {
        panic!("one untaken seed")
    };
    assert_eq!(post.sender, Sender::Seed(SeedKind::Prompt));
    assert_eq!(post.text, SEED);
    assert!(records(&expected).iter().any(|row| matches!(row,
        Record::Transcript(Transcript::Import { message, .. }) if message.content.first_text().is_some_and(|text| text.contains(POST))
    )));
    for point in [Point::ResumeTruncated, Point::ResumeSynced] {
        let name = point.as_ref();
        let run = copy_run(&fixture, name, &source, bytes);
        cut(&fixture, name, Action::Resume, point, false);
        finish(&fixture, name, Action::Resume);
        let recovered = scan(&run);
        assert_eq!(facts(&recovered), expected_facts, "{point:?}");
        assert_eq!(
            serde_json::to_value(recovered.usage).unwrap(),
            serde_json::to_value(expected.usage).unwrap(),
            "{point:?}"
        );
        assert_eq!(
            recovered
                .replay
                .control(ROOT)
                .mail()
                .pending()
                .collect::<Vec<_>>(),
            [(seed, post)],
            "{point:?}"
        );
        assert_eq!(recovered.tear, None, "{point:?}");
        assert!(
            run.read(RECORD).unwrap().starts_with(&bytes[..start]),
            "{point:?}"
        );
        finish(&fixture, name, Action::Resume);
        assert_eq!(
            scan(&run).replay.written(),
            recovered.replay.written(),
            "a further resume must not write: {point:?}"
        );
    }
}

#[test]
fn scratch_rotation_retries_after_rename_and_make_without_reusing_the_old_directory() {
    let fixture = Fixture::new();
    let run = fixture.make_run(FRESH);
    cut(&fixture, FRESH, Action::Post, Point::PostCommitted, false);
    let binding = run.read("scratch").unwrap();
    let cache = fixture.scratch_cache();
    let dirs: Vec<_> = cache
        .list()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.stat.kind == Kind::Dir && entry.name.starts_with("run-"))
        .map(|entry| entry.name)
        .collect();
    let [name] = dirs.as_slice() else {
        panic!("one active scratch in {cache}")
    };
    let old = cache.dir(name).unwrap();
    old.publish("old-marker", b"before restart", Visibility::Private)
        .unwrap();
    cut(
        &fixture,
        FRESH,
        Action::Resume,
        Point::ScratchRetired,
        false,
    );
    assert!(cache.try_stat(name).unwrap().is_none());
    let mut child = Child::start(
        &fixture,
        FRESH,
        Action::Resume,
        Some(Point::ScratchMade),
        false,
    );
    child.reached(Point::ScratchMade);
    let fresh = cache.dir(name).unwrap();
    assert!(!old.same_directory(&fresh));
    assert!(fresh.dir("tmp").is_ok());
    old.publish("old-fd", b"after replacement", Visibility::Private)
        .unwrap();
    assert_eq!(old.read("old-marker").unwrap(), b"before restart");
    assert!(fresh.try_stat("old-marker").unwrap().is_none());
    assert!(fresh.try_stat("old-fd").unwrap().is_none());
    child.kill();
    finish(&fixture, FRESH, Action::Resume);
    assert_eq!(run.read("scratch").unwrap(), binding);
    let recovered = scan(&run);
    assert_eq!(
        recovered
            .replay
            .control(ROOT)
            .mail()
            .pending()
            .map(|(_, post)| post.text.as_str())
            .collect::<Vec<_>>(),
        [SEED]
    );
    assert_eq!(
        records(&recovered)
            .iter()
            .filter(|row| matches!(row, Record::Transcript(Transcript::Import { .. })))
            .count(),
        1
    );
}

fn last_line(run: &OwnDir) -> Line {
    read_last_line(&run.path().join(RECORD)).unwrap()
}

#[test]
fn cross_agent_decisions_survive_uncertified_cuts_as_whole_lines() {
    let fixture = Fixture::new();
    let first = AgentId::new(1);
    let second = AgentId::new(2);
    for point in [
        Point::BirthCommitted,
        Point::BirthBound,
        Point::ReportCommitted,
        Point::MessageCommitted,
        Point::CloseCommitted,
        Point::DismissCommitted,
    ] {
        let name = point.as_ref();
        let run = fixture.make_run(name);
        let action = if point == Point::BirthBound {
            Action::Spawn
        } else {
            Action::Tree
        };
        cut(&fixture, name, action, point, true);
        let tree = scan(&run);
        assert_eq!(
            tree.replay.written().commit,
            certified(&run).commit + 1,
            "{point:?}"
        );
        let line = last_line(&run);
        let reaches_root = |report: &Option<(AgentId, String)>| {
            report.as_ref().is_some_and(|(parent, _)| *parent == ROOT)
        };
        let holds = match (point, &line) {
            (Point::BirthCommitted | Point::BirthBound, Line::Decision(Decision::Birth(birth))) => {
                assert_eq!(tree.replay.control(first).mail().pending().count(), 1);
                birth.child == first && birth.lineage().parent() == Some(ROOT)
            }
            (
                Point::ReportCommitted,
                Line::Decision(Decision::Pay {
                    agent,
                    status: Status::Replied(_),
                    report,
                }),
            ) => *agent == first && reaches_root(report),
            (
                Point::MessageCommitted,
                Line::Decision(Decision::Message {
                    actor,
                    target,
                    text,
                    ..
                }),
            ) => *actor == ROOT && *target == first && text.contains("a second task"),
            (
                Point::CloseCommitted,
                Line::Decision(Decision::Close {
                    target,
                    failed: Some(Cause::Ended),
                    report,
                    ..
                }),
            ) => *target == first && reaches_root(report),
            (Point::DismissCommitted, Line::Decision(Decision::Dismiss { actor, helper, .. })) => {
                *actor == ROOT && *helper == second
            }
            _ => false,
        };
        assert!(holds, "{point:?}: {line:?}");
    }
}

#[test]
fn epochs_and_fires_are_single_written_decisions_but_a_root_cut_is_not() {
    let fixture = Fixture::new();
    for (action, point) in [
        (Action::Clear, Point::ClearCommitted),
        (Action::Rebind, Point::RebindCommitted),
        (Action::Timer, Point::FireCommitted),
        (Action::RootCut, Point::RootCut),
    ] {
        let name = point.as_ref();
        let run = fixture.make_run(name);
        cut(&fixture, name, action, point, true);
        let tree = scan(&run);
        let through = certified(&run);
        if point == Point::RootCut {
            assert_eq!(tree.replay.written(), through);
            assert_eq!(
                tree.replay
                    .control(ROOT)
                    .mail()
                    .pending()
                    .map(|(_, post)| post.text.as_str())
                    .collect::<Vec<_>>(),
                [POST]
            );
            assert_eq!(tree.replay.control(ROOT).mail().life(), Life::Idle);
        } else {
            // A fire posts a wakeup, and the woken root certifies its own
            // line before it acts or parks.
            if point != Point::FireCommitted {
                assert!(tree.replay.written().commit > through.commit, "{point:?}");
            }
            let line = last_line(&run);
            let holds = match (point, &line) {
                (Point::ClearCommitted, Line::Decision(Decision::Clear { owner, .. }))
                | (Point::RebindCommitted, Line::Decision(Decision::Rebind { owner, .. })) => {
                    *owner == ROOT
                }
                (
                    Point::FireCommitted,
                    Line::Decision(Decision::Fire {
                        agent,
                        label,
                        next_unix_ms: None,
                        wakeup: Some(_),
                        ..
                    }),
                ) => *agent == ROOT && label == "alarm",
                _ => false,
            };
            assert!(holds, "{point:?}: {line:?}");
        }
    }
}

fn tool_results(tree: &recover::ValidatedTree) -> Vec<ToolResult> {
    records(tree)
        .into_iter()
        .filter_map(|row| match row {
            Record::Transcript(Transcript::ToolResult(result)) => Some(result),
            _ => None,
        })
        .collect()
}

fn dispatches(tree: &recover::ValidatedTree) -> Vec<String> {
    records(tree)
        .into_iter()
        .filter_map(|row| match row {
            Record::Transcript(Transcript::ToolDispatched { id }) => Some(id),
            _ => None,
        })
        .collect()
}

fn certified(run: &OwnDir) -> Cursor {
    *certifications(run).last().unwrap()
}

/// Every cursor a sync marked, in order.
fn certifications(run: &OwnDir) -> Vec<Cursor> {
    let bytes = run.read(SIDECAR).unwrap();
    let (entries, torn) = bytes.as_chunks::<16>();
    assert!(
        !entries.is_empty() && torn.is_empty(),
        "incomplete cursor journal in {run}"
    );
    let record = run.read(RECORD).unwrap();
    entries
        .iter()
        .scan(Cursor::start(), |last, pair| {
            let commit = u64::from_le_bytes(pair[..8].try_into().unwrap());
            let end = u64::from_le_bytes(pair[8..].try_into().unwrap());
            let segment =
                &record[usize::try_from(last.end).unwrap()..usize::try_from(end).unwrap()];
            assert_eq!(segment.last(), Some(&b'\n'), "cursor {commit} in {run}");
            assert_eq!(
                commit - last.commit,
                u64::try_from(segment.split_inclusive(|&byte| byte == b'\n').count()).unwrap()
            );
            *last = Cursor { commit, end };
            Some(*last)
        })
        .collect()
}

fn copy_run(fixture: &Fixture, name: &str, source: &OwnDir, bytes: &[u8]) -> OwnDir {
    let run = fixture.make_run(name);
    let _lock = RunLock::try_acquire(&run).unwrap();
    run.publish(
        "scratch",
        &source.read("scratch").unwrap(),
        Visibility::Private,
    )
    .unwrap();
    run.publish(RECORD, bytes, Visibility::Private).unwrap();
    run
}

fn facts(tree: &recover::ValidatedTree) -> Vec<serde_json::Value> {
    records(tree)
        .iter()
        .map(|row| serde_json::to_value(row).unwrap())
        .collect()
}
