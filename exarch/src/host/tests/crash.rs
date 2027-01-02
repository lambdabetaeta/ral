//! A cut is a closed protocol message, not a line of subprocess output.

#![cfg(unix)]

mod driver;

use self::driver::{Action, Child, Fixture};
use crate::app::{BOARD, ExarchateLock};
use crate::crash::{Point, SIDECAR};
use crate::record::{
    AgentCommand, AgentId, Cause, Control, Cursor, Decision, Dismisser, Life, Line, RECORD, Record,
    Recorded, SeedKind, Sender, Status, ToolResult, Transcript, read_last_line, recover,
};
use ral_core::own::OwnDir;
use ral_core::path::{Kind, Visibility};
use std::io::Read as _;

const ROOT: AgentId = AgentId::new(0);
const FRESH: &str = "fresh";
const POST: &str = "remember this pending post";
const SEED: &str = "resume this exarchate";
const LATER: &str = "appended after capture";

fn scan(dir: &OwnDir) -> recover::ValidatedTree {
    let _lock = ExarchateLock::try_existing(dir).unwrap();
    recover::scan(dir.open_update(RECORD).unwrap(), dir)
        .unwrap_or_else(|error| panic!("cannot scan {dir}: {error}"))
}

fn records(tree: &recover::ValidatedTree) -> Vec<Record> {
    tree.records(ROOT)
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
fn releases_a_staged_exarchate_and_recovers_a_published_one_after_sigkill() {
    let fixture = Fixture::new();
    let dir = fixture.make_dir(FRESH);
    let mut child = Child::start(
        &fixture,
        FRESH,
        Action::Fresh,
        Some(Point::StartStaged),
        true,
    );
    child.reached(Point::StartStaged);
    assert!(dir.try_stat(RECORD).unwrap().is_none());
    assert!(dir.try_stat(SIDECAR).unwrap().is_none());
    child.release();
    child.finish();
    let started = scan(&dir);
    assert_eq!(started.replay.written().commit, 1);
    assert_eq!(certified(&dir), started.replay.written());

    let dir = fixture.make_dir("published");
    cut(
        &fixture,
        "published",
        Action::Fresh,
        Point::StartPublished,
        true,
    );
    let published = scan(&dir);
    assert_eq!(published.replay.written().commit, 1);
    assert!(dir.try_stat(SIDECAR).unwrap().is_none());
    finish(&fixture, "published", Action::Quiesce);
    let resumed = scan(&dir);
    assert_eq!(
        resumed.replay.written().commit,
        published.replay.written().commit + 1
    );
    assert_eq!(resumed.replay.control(ROOT).mail().life(), Life::Idle);
    finish(&fixture, "published", Action::Quiesce);
    assert_eq!(
        scan(&dir).replay.written(),
        resumed.replay.written(),
        "the opening is not repeated"
    );
}

#[test]
fn an_opening_prompt_is_published_with_the_start_line_or_not_at_all() {
    let fixture = Fixture::new();
    let staged = fixture.make_dir(FRESH);
    cut(
        &fixture,
        FRESH,
        Action::RetrySource,
        Point::StartStaged,
        false,
    );
    assert!(staged.try_stat(RECORD).unwrap().is_none());

    let dir = fixture.make_dir("published");
    cut(
        &fixture,
        "published",
        Action::RetrySource,
        Point::StartPublished,
        false,
    );
    let tree = scan(&dir);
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
fn kill_during_scratch_binding_leaves_an_unpublished_exarchate() {
    let fixture = Fixture::new();
    let dir = fixture.make_dir(FRESH);
    cut(&fixture, FRESH, Action::Fresh, Point::ScratchBound, true);
    assert!(dir.try_stat("scratch").unwrap().is_some());
    assert!(dir.try_stat(RECORD).unwrap().is_none());
    assert!(dir.try_stat(SIDECAR).unwrap().is_none());
    drop(ExarchateLock::try_existing(&dir).unwrap()); // SIGKILL releases the exarchate lock
}

#[test]
fn power_loss_drops_or_tears_only_an_uncertified_post() {
    let fixture = Fixture::new();
    let dir = fixture.make_dir(FRESH);
    cut(&fixture, FRESH, Action::Post, Point::ActCommitted, true);
    let full = scan(&dir);
    let end = certified(&dir);
    let bytes = dir.read(RECORD).unwrap();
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
    let prefix = copy_exarchate(&fixture, "prefix", &dir, &bytes[..kept]);
    let tear = copy_exarchate(&fixture, "tear", &dir, &bytes[..torn]);
    assert_eq!(scan(&prefix).replay.written(), end);
    assert_eq!(scan(&tear).tear(), Some((end.end, torn as u64)));
    assert_eq!(scan(&tear).replay.written(), end);
    let mut held = tear.open(RECORD).unwrap();
    for name in ["prefix", "tear"] {
        finish(&fixture, name, Action::Quiesce);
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
    assert_eq!(recovered.tear(), None);
    assert!(tear.read(RECORD).unwrap().starts_with(&bytes[..kept]));
    assert_eq!(
        dir.read(RECORD).unwrap(),
        bytes,
        "editing images must not alter the source"
    );
}

#[test]
fn a_seed_taken_but_not_committed_is_imported_not_dispatched_on_unseeded_resume() {
    let fixture = Fixture::new();
    let dir = fixture.make_dir(FRESH);
    cut(&fixture, FRESH, Action::Batch, Point::ItemsTaken, true);
    let crashed = scan(&dir);
    let mail = crashed.replay.control(ROOT).mail();
    let [(seed, post)] = mail.pending().collect::<Vec<_>>()[..] else {
        panic!("the certified seed must still be pending")
    };
    assert_eq!(post.sender, Sender::Seed(SeedKind::Prompt));
    assert_eq!(crashed.replay.written(), certified(&dir));
    assert!(
        !records(&crashed)
            .iter()
            .any(|row| matches!(row, Record::Control(Control::Taken { .. })))
    );
    finish(&fixture, FRESH, Action::Quiesce);
    let recovered = scan(&dir);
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
    let kill = fixture.make_dir(FRESH);
    let term = fixture.make_dir("terminated");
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
    for (name, dir) in [(FRESH, &kill), ("terminated", &term)] {
        assert_eq!(scan(dir).replay.written(), certified(dir));
        finish(&fixture, name, Action::Quiesce);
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
        let dir = fixture.make_dir(name);
        let action = if point == Point::BatchCall2Started {
            Action::DressedBatch
        } else {
            Action::Batch
        };
        cut(&fixture, name, action, point, false);
        finish(&fixture, name, Action::Quiesce);
        let tree = scan(&dir);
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
    let source = fixture.make_dir(FRESH);
    cut(
        &fixture,
        FRESH,
        Action::RetrySource,
        Point::ActCommitted,
        true,
    );
    let offset = certified(&source).end;
    let full = source.read(RECORD).unwrap();
    let end = full.len() - 1;
    let start = usize::try_from(offset).unwrap();
    assert!(start < end && full[end] == b'\n');
    let bytes = &full[..end];
    let baseline = copy_exarchate(&fixture, "baseline", &source, bytes);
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
        Record::Transcript(Transcript::Resumed { received, .. }) if received.contains(POST)
    )));
    for point in [Point::ResumeTruncated, Point::ResumeSynced] {
        let name = point.as_ref();
        let dir = copy_exarchate(&fixture, name, &source, bytes);
        cut(&fixture, name, Action::Resume, point, false);
        finish(&fixture, name, Action::Resume);
        let recovered = scan(&dir);
        assert_eq!(facts(&recovered), expected_facts, "{point:?}");
        assert_eq!(
            serde_json::to_value(recovered.replay.usage()).unwrap(),
            serde_json::to_value(expected.replay.usage()).unwrap(),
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
        assert_eq!(recovered.tear(), None, "{point:?}");
        assert!(
            dir.read(RECORD).unwrap().starts_with(&bytes[..start]),
            "{point:?}"
        );
        finish(&fixture, name, Action::Resume);
        assert_eq!(
            scan(&dir).replay.written(),
            recovered.replay.written(),
            "a further resume must not write: {point:?}"
        );
    }
}

#[test]
fn scratch_rotation_retries_after_rename_and_make_without_reusing_the_old_directory() {
    let fixture = Fixture::new();
    let dir = fixture.make_dir(FRESH);
    cut(&fixture, FRESH, Action::Post, Point::ActCommitted, false);
    let binding = dir.read("scratch").unwrap();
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
    old.write_new("old-marker", b"before restart", Visibility::Private)
        .unwrap();
    cut(
        &fixture,
        FRESH,
        Action::Resume,
        Point::ScratchRetired,
        false,
    );
    assert!(cache.try_stat(name).unwrap().is_none());
    assert_eq!(old.read("old-marker").unwrap(), b"before restart");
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
    assert!(fresh.try_stat("old-marker").unwrap().is_none());
    child.kill();
    finish(&fixture, FRESH, Action::Resume);
    assert_eq!(dir.read("scratch").unwrap(), binding);
    let recovered = scan(&dir);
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
            .filter(|row| matches!(row, Record::Transcript(Transcript::Resumed { .. })))
            .count(),
        1
    );
}

/// A post that the board has is told once, on whichever side of its line the exarchate is cut, and
/// however far the resume that tells it gets.
#[test]
fn a_post_cut_on_either_side_of_its_line_is_told_once() {
    let fixture = Fixture::new();
    let told = |dir: &OwnDir| {
        let record = dir.read(RECORD).unwrap();
        (record.split(|&byte| byte == b'\n'))
            .filter_map(crate::record::parse_line)
            .filter(|(_, line)| matches!(line, Line::Decision(Decision::Post { .. })))
            .count()
    };
    for point in [Point::PostWritten, Point::PostCommitted] {
        let name = point.as_ref();
        let source = fixture.make_dir(name);
        cut(&fixture, name, Action::Tree, point, true);
        let before = source.read(RECORD).unwrap();
        finish(&fixture, name, Action::Resume);
        assert_eq!(told(&source), 1, "{name}");
        let after = source.read(RECORD).unwrap();
        let batch = after.iter().enumerate().skip(before.len());
        for (end, _) in batch.filter(|&(_, &byte)| byte == b'\n') {
            let prefix = format!("{name}-{end}");
            let dir = copy_exarchate(&fixture, &prefix, &source, &after[..=end]);
            let board = source.read(BOARD).unwrap();
            dir.write_new(BOARD, &board, Visibility::Private).unwrap();
            finish(&fixture, &prefix, Action::Resume);
            assert_eq!(told(&dir), 1, "{prefix}");
        }
    }
}

fn last_line(dir: &OwnDir) -> Line {
    read_last_line(&dir.path().join(RECORD)).unwrap()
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
        Point::PostCommitted,
        Point::CloseCommitted,
        Point::DismissCommitted,
    ] {
        let name = point.as_ref();
        let dir = fixture.make_dir(name);
        let action = if point == Point::BirthBound {
            Action::Spawn
        } else {
            Action::Tree
        };
        cut(&fixture, name, action, point, true);
        let tree = scan(&dir);
        assert_eq!(
            tree.replay.written().commit,
            certified(&dir).commit + 1,
            "{point:?}"
        );
        let line = last_line(&dir);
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
                    ..
                }),
            ) => *agent == first && reaches_root(report),
            (Point::PostCommitted, Line::Decision(Decision::Post { from, to, text, .. })) => {
                *from == ROOT && *to == [first] && text.contains("a second task")
            }
            (
                Point::CloseCommitted,
                Line::Decision(Decision::Close {
                    target,
                    report: Some((Cause::Ended, (parent, _))),
                    ..
                }),
            ) => *target == first && *parent == ROOT,
            (
                Point::DismissCommitted,
                Line::Decision(Decision::Dismiss {
                    by: Dismisser::Agent { agent, .. },
                    target,
                    ..
                }),
            ) => *agent == ROOT && *target == second,
            _ => false,
        };
        assert!(holds, "{point:?}: {line:?}");
        if point == Point::DismissCommitted {
            finish(&fixture, name, Action::Resume);
            let replay = scan(&dir).replay;
            let life = replay.control(second).mail().life();
            assert_eq!(life, Life::Dismissed { by_person: false });
            for (agent, told) in [
                (second, "You were dismissed before that"),
                (ROOT, "Surviving helpers: second (agent 2, dismissed)"),
            ] {
                let context = replay.context(agent).unwrap().rendered();
                let read = serde_json::to_string(&context).unwrap();
                assert!(read.contains(told), "{read}");
            }
        }
    }
}

#[test]
fn epochs_and_fires_are_single_written_decisions_but_a_root_cut_is_not() {
    let fixture = Fixture::new();
    for (action, point) in [
        (Action::Clear, Point::ClearCommitted),
        (Action::Withdraw, Point::RebindCommitted),
        (Action::Timer, Point::FireCommitted),
        (Action::RootCut, Point::RootCut),
    ] {
        let name = point.as_ref();
        let dir = fixture.make_dir(name);
        cut(&fixture, name, action, point, true);
        let tree = scan(&dir);
        let through = certified(&dir);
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
            let line = last_line(&dir);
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

#[test]
fn a_folder_asked_back_is_not_shared_after_any_cut() {
    let fixture = Fixture::new();
    for point in [
        Point::ActCommitted,
        Point::ItemsTaken,
        Point::FoldersAsked,
        Point::FoldersChanged,
        Point::RebindCommitted,
    ] {
        let name = point.as_ref();
        let dir = fixture.make_dir(name);
        cut(&fixture, name, Action::Withdraw, point, true);
        // Whether the asking is in the log, with the folder shared exactly if not.
        let asked = || {
            let tree = scan(&dir);
            let asked = records(&tree).iter().any(|row| {
                matches!(row, Record::Control(Control::Posted(post))
                    if matches!(post.sender, Sender::Command(AgentCommand::Folder(_))))
            });
            let shared = tree.replay.control(ROOT).shared().count();
            assert_eq!(shared, usize::from(!asked), "{point:?}");
            asked
        };
        let cut_at = asked();
        assert!(
            cut_at || matches!(point, Point::ActCommitted | Point::ItemsTaken),
            "the asking is certified before anything is done: {point:?}"
        );
        finish(&fixture, name, Action::Quiesce);
        assert_eq!(asked(), cut_at, "{point:?}");
    }
}

#[test]
fn a_cut_command_is_resumed_with_the_file_it_wrote_and_the_program_it_ran() {
    let fixture = Fixture::new();
    let dir = fixture.make_dir(FRESH);
    cut(
        &fixture,
        FRESH,
        Action::Effects,
        Point::BatchCall2Started,
        false,
    );
    finish(&fixture, FRESH, Action::Quiesce);
    let account = &tool_results(&scan(&dir))[1].content;
    assert!(
        account.contains("wrote.txt") && account.contains("/usr/bin/env"),
        "{account}"
    );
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

/// The last cursor a sync marked, each of which ends a line.
fn certified(dir: &OwnDir) -> Cursor {
    let bytes = dir.read(SIDECAR).unwrap();
    let (entries, torn) = bytes.as_chunks::<16>();
    assert!(torn.is_empty(), "incomplete cursor journal in {dir}");
    let record = dir.read(RECORD).unwrap();
    let mut cursors = entries.iter().map(|entry| {
        let half = |at: usize| u64::from_le_bytes(entry[at..at + 8].try_into().unwrap());
        let (commit, end) = (half(0), half(8));
        let prefix = &record[..usize::try_from(end).unwrap()];
        let lines = prefix.split_inclusive(|&byte| byte == b'\n').count();
        assert_eq!(prefix.last(), Some(&b'\n'), "cursor {commit} in {dir}");
        assert_eq!(lines as u64, commit, "cursor {commit} in {dir}");
        Cursor { commit, end }
    });
    cursors.next_back().expect("a certified start line")
}

fn copy_exarchate(fixture: &Fixture, name: &str, source: &OwnDir, bytes: &[u8]) -> OwnDir {
    let dir = fixture.make_dir(name);
    let _lock = ExarchateLock::try_acquire(&dir).unwrap();
    dir.write_new(
        "scratch",
        &source.read("scratch").unwrap(),
        Visibility::Private,
    )
    .unwrap();
    dir.write_new(RECORD, bytes, Visibility::Private).unwrap();
    dir
}

fn facts(tree: &recover::ValidatedTree) -> Vec<String> {
    records(tree).iter().map(|row| format!("{row:?}")).collect()
}
