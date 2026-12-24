use super::*;
use crate::bus::{Publisher, Run, Signal};
use crate::provider::{Selected, Usage};
use crate::record::context::Context;
use crate::record::{
    Birth, BirthKind, Cause, Decision, Draft, Forensic, LocalControl, LocalTranscript, RECORD,
};
use ral_core::own::{OwnDir, TestDir};
use ral_core::protocol::RecordedGrants;
use std::sync::mpsc;

const ROOT: AgentId = AgentId::new(0);

#[derive(Debug)]
enum Event {
    Born(AgentId, Cursor),
    Commit(Box<NonEmpty<Commit>>),
    State(AgentId),
}

/// The run's feed, read back as events.
struct Capture {
    publisher: Arc<Publisher>,
    feed: FleetBus,
}

impl Capture {
    fn new() -> Self {
        let (publisher, feed) = FleetBus::session();
        Self { publisher, feed }
    }

    fn drain(&self) -> Vec<Event> {
        std::iter::from_fn(|| self.feed.rx().try_recv().ok())
            .filter_map(|signal| match signal {
                Signal::Born(agent, born) => Some(Event::Born(agent, born.cursor)),
                Signal::Commit(commits) => Some(Event::Commit(Box::new(commits))),
                Signal::Transient(agent, _) => Some(Event::State(agent)),
                Signal::Log(_) => None,
            })
            .collect()
    }

    fn usage(&self) -> Usage {
        self.publisher.meter().total()
    }
}

fn head(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: Selected::for_test("model"),
        grants: RecordedGrants::default(),
        began: None,
    }
}

/// A founded run, its session scope and its feed.
pub(in crate::bus) fn founded(name: &str) -> (TestDir, SessionScope, FleetBus, Arc<Run>) {
    let (dir, scope, capture, run, _) = found(name);
    (dir, scope, capture.feed, run)
}

fn found(name: &str) -> (TestDir, SessionScope, Capture, Arc<Run>, Commit) {
    let dir = OwnDir::for_test(name).unwrap();
    let scope = SessionScope::default();
    let capture = Capture::new();
    let (run, commit) = Run::found(
        &dir,
        &scope,
        capture.publisher.clone(),
        Decision::Found {
            started: head("root"),
            resumable: true,
            place: None,
            system: "system".into(),
        },
    )
    .unwrap();
    (dir, scope, capture, run, commit)
}

fn helper(run: &Run) -> (AgentId, Commit) {
    let id = run.allocate().unwrap();
    let spawn = Decision::Birth(Birth {
        child: id,
        actor: ROOT,
        started: head("helper"),
        kind: BirthKind::Helper {
            task: "task".into(),
            memory: crate::record::Memory::Amnemon,
        },
        system: "system".into(),
        rows: vec![
            Forensic::SystemNote {
                text: "spawn".into(),
            }
            .into(),
        ],
    });
    let commit = run.write(spawn, None).unwrap().commits.pop().unwrap();
    (id, commit)
}

#[test]
fn attachment_is_ordered_with_its_cursor_and_certificate() {
    let (_dir, scope, capture, run, first) = found("attachment");
    let root = run.emitter(ROOT);
    let home = scope.child();
    let (child, born) = helper(&run);
    let child_emit = run.emitter(child);
    let child_home = home.child();
    assert!(matches!(
        child_emit.attach_for_test("helper", Some(ROOT), &child_home),
        Err(Unavailable::Ended)
    ));
    assert!(capture.drain().is_empty());
    root.attach_for_test("root", None, &home).unwrap();
    assert!(
        matches!(capture.drain().as_slice(), [Event::Born(id, cursor)]
        if *id == ROOT && cursor.commit == born.number() && cursor.end == born.bytes().end)
    );
    root.assert_synced_through(first.number());
    run.certify(born.number()).unwrap();
    child_emit
        .attach_for_test("helper", Some(ROOT), &child_home)
        .unwrap();
    child_emit.transient(Transient::Boundary);
    assert!(matches!(capture.drain().as_slice(),
        [Event::Born(id, cursor), Event::State(source)]
        if *id == child && *source == child && cursor.commit == born.number()));
}

#[test]
fn a_line_publishes_once_with_ordered_participants_and_distinct_previous_touches() {
    let (_dir, scope, capture, run, _) = found("publication");
    let root = run.emitter(ROOT);
    let home = scope.child();
    root.attach_for_test("root", None, &home).unwrap();
    let (child, birth) = helper(&run);
    let child_emit = run.emitter(child);
    run.certify(birth.number()).unwrap();
    child_emit
        .attach_for_test("helper", Some(ROOT), &home.child())
        .unwrap();
    drop(capture.drain());
    let child_row = child_emit.emit(Forensic::Cancelled).unwrap();
    drop(capture.drain());
    let message = Decision::Message {
        actor: child,
        target: ROOT,
        text: "message".into(),
        rows: vec![
            Forensic::SystemNote {
                text: "message".into(),
            }
            .into(),
        ],
    };
    let line = run.write(message, None).unwrap();
    let events = capture.drain();
    let [Event::Commit(slices)] = events.as_slice() else {
        panic!("one publication: {events:?}");
    };
    assert_eq!(slices.first.agent(), child);
    assert_eq!(slices.first.prev(), child_row.locus().seq().commit());
    assert_eq!(slices.rest[0].agent(), ROOT);
    assert_eq!(slices.rest[0].prev(), birth.number());
    assert_eq!(
        (line.commits[0].number(), line.commits[1].number()),
        (slices.first.number(), slices.first.number())
    );
    assert_eq!(slices.rest[0].records().first.locus().seq().index(), 1);
}

#[test]
fn bounded_catch_up_reports_sibling_tails_without_certifying_them() {
    let (_dir, _scope, capture, run, _) = found("sibling-tail");
    let root = run.emitter(ROOT);
    let (child, born) = helper(&run);
    run.certify(born.number()).unwrap();
    let child = run.emitter(child);
    let usage = Usage {
        input: 7,
        output: 3,
        ..Usage::default()
    };
    let row = child
        .emit(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        })
        .unwrap();
    let lines = root
        .reader()
        .since(
            Some(Cursor {
                commit: born.number(),
                end: born.bytes().end,
            }),
            born.number(),
            None,
        )
        .unwrap();
    let steps = lines.collect::<io::Result<Vec<_>>>().unwrap();
    let founding = root.reader().since(None, 0, Some(1)).unwrap();
    assert_eq!(founding.count(), 1, "no line past the bound is read");
    assert_eq!(root.certified(), born.number());
    assert!(matches!(steps.as_slice(), [(cursor, None)] if cursor.end == row.locus().bytes().end));
    assert_eq!(capture.usage().input, 7);
    assert!(root.is_synced());
    assert!(!child.is_synced());
    assert!(child.reader().snapshot().is_ok());
    assert!(child.is_synced(), "a snapshot certifies what it reads");
}

#[test]
fn a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree() {
    let (dir, scope, capture, run, head) = found("refusal");
    let root = run.emitter(ROOT);
    let home = scope.child();
    root.attach_for_test("root", None, &home).unwrap();
    let before = run.control(ROOT);
    let settled = LocalControl::JobSettled {
        job: 99.into(),
        stopped: false,
    };
    assert!(matches!(
        run.write_rows(ROOT, rows_of(NonEmpty::one(settled), []), None),
        Err(Unavailable::Ended)
    ));
    assert_eq!(before, run.control(ROOT));
    assert_eq!(dir.read(RECORD).unwrap().len() as u64, head.bytes().end);
    assert!(home.is_cancelled());
    assert!(
        root.emit(Forensic::Cancelled).is_err(),
        "a cut root is mute"
    );
    assert_eq!(run.written().unwrap().commit, head.number());
    assert!(!scope.child().is_cancelled());
    assert!(matches!(root.fault().unwrap().cause(), Cause::Refused(_)));
    assert!(run.health().is_ok());
    assert!(matches!(capture.drain().as_slice(), [Event::Born(..)]));
}

#[test]
fn a_transcript_needs_its_owners_context_before_writing() {
    let (dir, _scope, _capture, run, head) = found("context-witness");
    let root = run.emitter(ROOT);
    let mut context =
        Context::born(ROOT, (*dir).clone(), [], None, None).expect("no row to refuse");
    let records = || {
        NonEmpty::one(LocalRow::Authored(
            LocalTranscript::System {
                text: "next".into(),
            }
            .into(),
        ))
    };
    let commit = run.write_rows(ROOT, records(), Some(&mut context)).unwrap();
    assert_eq!(commit.prev(), head.number());
    assert_eq!(&**context.system(), "next");
    assert!(matches!(
        run.write_rows(ROOT, records(), None),
        Err(Unavailable::Ended)
    ));
    assert_eq!(run.written().unwrap().commit, commit.number());
    assert!(matches!(root.fault().unwrap().cause(), Cause::Refused(_)));
}

#[test]
fn reopening_uses_the_scanned_handles_cursor_and_previous_touch() {
    let (dir, scope, capture, run, _) = found("reopen");
    let (child, born) = helper(&run);
    let later = run.emitter(child).emit(Forensic::Cancelled).unwrap();
    drop(run);
    let tree = crate::record::recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let cursor = tree.replay.written();
    let draft = Draft::new(tree.replay, 0);
    let log = draft.install(tree.file).log;
    let run = Run::new(log, &scope, capture.publisher);
    run.certify(cursor.commit).unwrap();
    let next = run
        .emitter(ROOT)
        .commit(NonEmpty::one(Forensic::Cancelled.into()))
        .unwrap();
    assert_eq!(next.prev(), born.number());
    assert_eq!(next.number(), later.locus().seq().commit() + 1);
    assert_eq!(next.bytes().start, later.locus().bytes().end);
    assert!(run.allocate().unwrap() > child);
}

#[test]
fn a_close_detaches_but_its_line_still_certifies() {
    let (_dir, scope, capture, run, _) = found("detach-at-close");
    let root = run.emitter(ROOT);
    let home = scope.child();
    root.attach_for_test("root", None, &home).unwrap();
    drop(capture.drain());
    let close = Decision::Close {
        target: ROOT,
        closed: Vec::new(),
        taken: None,
        withdrawn: Vec::new(),
        report: None,
    };
    let close = run.write(close, None).unwrap().commits.pop().unwrap();
    assert_eq!(root.closed_at(), Some(close.number()));
    assert!(matches!(root.admit(), Err(Unavailable::Ended)));
    assert!(!run.releasable(ROOT));
    root.transient(Transient::Boundary);
    run.certify(close.number()).unwrap();
    assert!(run.releasable(ROOT));
    assert!(matches!(capture.drain().as_slice(), [Event::Commit(slices)]
        if slices.first.number() == close.number()));
}

#[test]
fn certification_ignores_appends_during_a_flush_and_covered_joins_add_no_boundary() {
    let (_dir, _scope, _capture, run, _) = found("flush-append");
    let root = run.emitter(ROOT);
    let first = root
        .emit(Forensic::Cancelled)
        .unwrap()
        .locus()
        .seq()
        .commit();
    let count = root.sync_count();
    let (inside, entered) = mpsc::channel();
    let (leave, outside) = mpsc::channel();
    root.before_sync(move || {
        inside.send(()).unwrap();
        outside.recv().unwrap();
        Ok(())
    });
    let later = std::thread::scope(|threads| {
        let flush = threads.spawn(|| run.certify(first));
        entered.recv().unwrap();
        let later = root
            .emit(Forensic::Cancelled)
            .unwrap()
            .locus()
            .seq()
            .commit();
        leave.send(()).unwrap();
        flush.join().unwrap().unwrap();
        later
    });
    assert!(later > first);
    assert!(!root.is_synced());
    assert_eq!(root.certified(), first);
    run.certify(first).unwrap();
    assert_eq!(root.sync_count(), count + 1);
    assert!(root.reader().snapshot().is_ok());
    assert_eq!(root.sync_count(), count + 2);
    root.assert_synced_through(later);
}

#[test]
fn a_failed_sync_is_sticky_but_a_certified_line_stays_certified() {
    let (_dir, scope, capture, run, head) = found("failed-flush");
    let root = run.emitter(ROOT);
    root.before_sync(|| Err(io::Error::other("injected sync failure")));
    let dirty = root.emit(Forensic::Cancelled).unwrap();
    let Err(Unavailable::Failed(first)) = run.certify(dirty.locus().seq().commit()) else {
        panic!("sync must fail");
    };
    let Err(Unavailable::Failed(again)) = run.certify(dirty.locus().seq().commit()) else {
        panic!("an uncertified line must check health");
    };
    assert!(Arc::ptr_eq(&first, &again));
    run.certify(head.number()).unwrap();
    assert!(scope.child().is_cancelled());
    assert!(capture.drain().is_empty());
}

#[test]
fn a_partial_write_sets_the_run_fault_and_poison_does_not_replace_it() {
    let (dir, scope, _capture, run, head) = found("partial-append");
    let root = run.emitter(ROOT);
    let notified = run.notifications();
    root.fail_after(3);
    let Err(Unavailable::Failed(first)) = root.emit(Forensic::Cancelled) else {
        panic!("append must fail");
    };
    assert!(run.notifications() > notified, "parked owners are woken");
    assert_eq!(dir.read(RECORD).unwrap().len() as u64, head.bytes().end + 3);
    assert!(scope.child().is_cancelled());
    // A write now would succeed, so it is the run that refuses it.
    run.fail_after(usize::MAX);
    let Err(Unavailable::Failed(again)) = root.emit(Forensic::Cancelled) else {
        panic!("a failed run takes no line");
    };
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(dir.read(RECORD).unwrap().len() as u64, head.bytes().end + 3);
    root.poison_append();
    let fault = root.fault().unwrap();
    assert!(Arc::ptr_eq(&first, &fault));
}

#[test]
fn an_unattached_line_is_announced_and_its_certification_after_it() {
    let (_dir, _scope, feed, run) = founded("bus-reach");
    let founding = run.written().unwrap();
    let note = Forensic::SystemNote { text: "n".into() };
    let line = run.emitter(ROOT).emit(note).unwrap().locus().seq().commit();
    let written = run.written().unwrap();
    assert_eq!(written.commit, line);
    run.certify(line).unwrap();
    let reaches: Vec<_> = std::iter::from_fn(|| feed.rx().try_recv().ok())
        .map(|signal| match signal {
            Signal::Log(reach) => (reach.written, reach.certified),
            _ => panic!("an unattached agent is shown nothing"),
        })
        .collect();
    assert_eq!(reaches, [(written, founding), (written, written)]);
}
