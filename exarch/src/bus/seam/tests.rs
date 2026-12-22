use super::*;
use crate::bus::{Publisher, Run, Signal};
use crate::provider::{Selected, Usage};
use crate::record::context::Context;
use crate::record::{Cause, Decision, Forensic, LocalControl, LocalTranscript};
use ral_core::own::{OwnDir, TestDir};
use ral_core::protocol::RecordedGrants;
use std::sync::mpsc;

const ROOT: AgentId = AgentId::new(0);

#[derive(Debug)]
enum Event {
    Born(AgentId, Cursor, u64),
    Commit(Box<NonEmpty<Commit>>),
    Synced(u64),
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
            .map(|signal| match signal {
                Signal::Born(agent, born) => Event::Born(agent, born.cursor, born.through),
                Signal::Commit(commits) => Event::Commit(Box::new(commits)),
                Signal::Synced { through } => Event::Synced(through),
                Signal::Transient(agent, _) => Event::State(agent),
            })
            .collect()
    }

    fn usage(&self) -> Usage {
        self.publisher.meter().total()
    }
}

fn head(name: &str, lineage: Lineage) -> Started {
    Started {
        name: name.into(),
        lineage,
        selected: Selected::for_test("model"),
        grants: RecordedGrants::default(),
    }
}

fn found(
    name: &str,
) -> (
    TestDir,
    SessionScope,
    Capture,
    Arc<Run>,
    ControlState,
    Commit,
) {
    let dir = OwnDir::for_test(name).unwrap();
    let scope = SessionScope::default();
    let capture = Capture::new();
    let (log, state, commit) = Run::found(
        &dir,
        &scope,
        capture.publisher.clone(),
        head("root", Lineage::Found { resumable: true }),
        "system".into(),
    )
    .unwrap();
    (dir, scope, capture, log, state, commit)
}

fn helper(run: &Run) -> (AgentId, ControlState, Commit) {
    let id = run.allocate().unwrap();
    let spawn = Decision::Spawn {
        child: id,
        started: head("helper", Lineage::Helper { parent: ROOT }),
        task: "task".into(),
        inherited: None,
        system: "system".into(),
        rows: vec![
            Forensic::SystemNote {
                text: "spawn".into(),
            }
            .into(),
        ],
    };
    let mut appended = run.decide(spawn, [], None, None).unwrap();
    let commit = appended.commits.pop().unwrap();
    (id, appended.born.unwrap(), commit)
}

#[test]
fn a_writer_fault_announces_the_run_cut() {
    let (_dir, scope, _capture, run, _, _) = found("failure-wake");
    let (wake, notification) = mpsc::channel();
    run.bind_cut_wake(move |root| wake.send(root).unwrap());
    let root = run.emitter(ROOT);
    root.fail_after(0);
    assert!(matches!(
        root.emit(Forensic::Cancelled),
        Err(Unavailable::Failed(_))
    ));
    assert!(scope.is_cancelled());
    assert_eq!(notification.try_recv().unwrap(), None);
}

#[test]
fn attachment_is_ordered_with_its_cursor_and_certificate_and_no_initial_synced_event() {
    let (_dir, scope, capture, run, _state, first) = found("attachment");
    let root = run.emitter(ROOT);
    let home = scope.child();
    let (child, _state, born) = helper(&run);
    let child_emit = run.emitter(child);
    let child_home = home.child();
    assert!(matches!(
        child_emit.attach("helper".into(), Some(ROOT), None, &child_home),
        Err(Unavailable::Ended)
    ));
    assert!(capture.drain().is_empty());
    root.attach("root".into(), None, None, &home).unwrap();
    assert!(
        matches!(capture.drain().as_slice(), [Event::Born(id, cursor, through)]
        if *id == ROOT && cursor.commit == born.number() && cursor.end == born.bytes().end && *through == first.number())
    );
    run.certify(born.number()).unwrap();
    child_emit
        .attach("helper".into(), Some(ROOT), None, &child_home)
        .unwrap();
    child_emit.transient(Transient::Boundary);
    assert!(matches!(capture.drain().as_slice(),
        [Event::Synced(first), Event::Born(id, cursor, through), Event::State(source)]
        if *first == born.number() && *id == child && *source == child && cursor.commit == *through && *through == born.number()));
}

#[test]
fn a_line_publishes_once_with_ordered_participants_and_distinct_previous_touches() {
    let (_dir, scope, capture, run, mut root_state, _) = found("publication");
    let root = run.emitter(ROOT);
    let home = scope.child();
    root.attach("root".into(), None, None, &home).unwrap();
    let (child, _state, birth) = helper(&run);
    let child_emit = run.emitter(child);
    run.certify(birth.number()).unwrap();
    child_emit
        .attach("helper".into(), Some(ROOT), None, &home.child())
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
    let line = run
        .decide(message, [(ROOT, &mut root_state)], None, None)
        .unwrap();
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
    let (_dir, _scope, capture, run, _, _) = found("sibling-tail");
    let root = run.emitter(ROOT);
    let (child, _, born) = helper(&run);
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
    let (through, lines) = root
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
    assert_eq!(through, born.number());
    assert!(matches!(steps.as_slice(), [(cursor, None)] if cursor.end == row.locus().bytes().end));
    assert_eq!(capture.usage().input, 7);
    assert!(root.is_synced());
    assert!(!child.is_synced());
    assert!(root.reader().snapshot().is_ok());
    assert!(child.reader().snapshot().is_err());
}

#[test]
fn a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree() {
    let (dir, scope, capture, run, mut state, head) = found("refusal");
    let root = run.emitter(ROOT);
    let home = scope.child();
    root.attach("root".into(), None, None, &home).unwrap();
    let before = state.clone();
    assert!(matches!(
        root.local(
            rows_of(
                NonEmpty::one(LocalControl::JobSettled {
                    job: 99.into(),
                    stopped: false
                }),
                [],
            ),
            Some(&mut state),
            None,
            None
        ),
        Err(Unavailable::Ended)
    ));
    assert_eq!(before, state);
    assert_eq!(
        dir.open(crate::record::RECORD)
            .unwrap()
            .metadata()
            .unwrap()
            .len(),
        head.bytes().end
    );
    assert!(home.is_cancelled());
    assert!(!scope.child().is_cancelled());
    assert!(matches!(root.fault().unwrap().cause(), Cause::Refused(_)));
    assert!(run.check_available().is_ok());
    assert!(matches!(capture.drain().as_slice(), [Event::Born(..)]));
}

#[test]
fn a_transcript_needs_its_owners_context_before_writing() {
    let (dir, _scope, _capture, run, _, head) = found("context-witness");
    let root = run.emitter(ROOT);
    let mut context = Context::new(ROOT, (*dir).clone());
    let records = || {
        NonEmpty::one(LocalRow::Authored(
            LocalTranscript::System {
                text: "next".into(),
            }
            .into(),
        ))
    };
    let commit = root
        .local(records(), None, Some(&mut context), None)
        .unwrap();
    assert_eq!(commit.prev(), head.number());
    assert_eq!(&**context.system(), "next");
    assert!(matches!(
        root.local(records(), None, None, None),
        Err(Unavailable::Ended)
    ));
    assert_eq!(run.written().unwrap().commit, commit.number());
    assert!(matches!(root.fault().unwrap().cause(), Cause::Refused(_)));
}

#[test]
fn reopening_uses_the_scanned_handles_cursor_and_previous_touch() {
    let (dir, scope, capture, run, _, _) = found("reopen");
    let (child, _, born) = helper(&run);
    let later = run.emitter(child).emit(Forensic::Cancelled).unwrap();
    drop(run);
    let tree = crate::record::recover::scan(dir.open_update(crate::record::RECORD).unwrap(), &dir)
        .unwrap();
    let cursor = tree.written;
    let log = Log::reopen(&dir, tree.file, cursor, tree.forest).unwrap();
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
fn a_close_detaches_but_a_boundary_still_publishes_its_watermark() {
    let (_dir, scope, capture, run, mut state, _) = found("detach-at-close");
    let root = run.emitter(ROOT);
    let home = scope.child();
    root.attach("root".into(), None, None, &home).unwrap();
    drop(capture.drain());
    let close = Decision::Close {
        target: ROOT,
        closed: Vec::new(),
        taken: None,
        withdrawn: Vec::new(),
        failed: None,
        report: None,
    };
    let close = run
        .decide(close, [(ROOT, &mut state)], None, None)
        .unwrap()
        .commits
        .pop()
        .unwrap();
    assert_eq!(root.closed_at(), Some(close.number()));
    assert!(matches!(root.admit(&home), Err(Unavailable::Ended)));
    assert!(!run.name_releasable(ROOT));
    root.transient(Transient::Boundary);
    run.certify(close.number()).unwrap();
    assert!(run.name_releasable(ROOT));
    assert!(
        matches!(capture.drain().as_slice(), [Event::Commit(slices), Event::Synced(line)]
        if slices.first.number() == close.number() && *line == close.number())
    );
}

#[test]
fn certification_ignores_appends_during_a_flush_and_covered_joins_add_no_boundary() {
    let (_dir, _scope, capture, run, _, _) = found("flush-append");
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
    assert!(root.reader().snapshot().is_err());
    assert!(matches!(capture.drain().as_slice(), [Event::Synced(line)] if *line == first));
    run.certify(first).unwrap();
    assert_eq!(root.sync_count(), count + 1);
    root.sync().unwrap();
    root.assert_synced_through(later);
}

#[test]
fn a_failed_sync_is_sticky_but_a_certified_line_stays_certified() {
    let (_dir, scope, capture, run, _, head) = found("failed-flush");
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
    let (dir, scope, _capture, run, _, head) = found("partial-append");
    let root = run.emitter(ROOT);
    root.fail_after(3);
    let Err(Unavailable::Failed(first)) = root.emit(Forensic::Cancelled) else {
        panic!("append must fail");
    };
    assert_eq!(
        dir.open(crate::record::RECORD)
            .unwrap()
            .metadata()
            .unwrap()
            .len(),
        head.bytes().end + 3
    );
    assert!(scope.child().is_cancelled());
    root.poison_append();
    let fault = root.fault().unwrap();
    assert!(Arc::ptr_eq(&first, &fault));
}
