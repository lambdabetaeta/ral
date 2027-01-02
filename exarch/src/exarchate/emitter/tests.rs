use super::*;
use crate::agent::testkit;
use crate::exarchate::Exarchate;
use crate::failure::RecordingFailure;
use crate::provider::ModelSelection;
use crate::record::context::Context;
use crate::record::tests::post_line;
use crate::record::{
    Birth, BirthKind, Cause, Cursor, Decision, Draft, Forensic, Ledger, LocalControl,
    LocalTranscript, PreState, RECORD,
};
use ral_core::own::{OwnDir, TestDir};
use ral_core::protocol::RecordedGrants;
use std::io::Read as _;
use std::sync::mpsc;

const ROOT: AgentId = AgentId::new(0);

/// Every commit of `emit`.
pub(crate) fn commits(emit: &Emitter) -> Vec<Commit> {
    commits_after(emit, None)
}

/// The commits of `emit` past `after`.
pub(crate) fn commits_after(emit: &Emitter, after: Option<Cursor>) -> Vec<Commit> {
    let mut commits = all_commits(emit.exarchate(), after);
    commits.retain(|commit| commit.agent() == emit.id());
    commits
}

/// The commits of every agent of `exarchate` past `after`.
pub(crate) fn all_commits(exarchate: &Exarchate, after: Option<Cursor>) -> Vec<Commit> {
    let after = after.map_or(0, |cursor| cursor.commit);
    let mut log = Vec::new();
    exarchate.record().unwrap().read_to_end(&mut log).unwrap();
    let mut ledger = Ledger::new();
    log.split_inclusive(|&byte| byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .flat_map(|line| ledger.read(line, |_, _| {}).unwrap())
        .filter(|commit| commit.number() > after)
        .collect()
}

fn head(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: ModelSelection::for_test("model"),
        grants: RecordedGrants::default(),
        began: None,
    }
}

/// A started exarchate and its session scope.
pub(in crate::exarchate) fn started(name: &str) -> (TestDir, SessionScope, Arc<Exarchate>) {
    let (dir, scope, exarchate, _) = start(name);
    (dir, scope, exarchate)
}

fn start(name: &str) -> (TestDir, SessionScope, Arc<Exarchate>, Commit) {
    let dir = OwnDir::for_test(name).unwrap();
    let scope = SessionScope::default();
    let (exarchate, commit) = Exarchate::start(
        &dir,
        &scope,
        Decision::Start {
            started: head("root"),
            tools: true,
            place: None,
            returns: false,
            machine: false,
            system: "system".into(),
        },
    )
    .unwrap();
    (dir, scope, exarchate, commit)
}

/// How often `agent` was written beside the log, if at all.
fn writes(exarchate: &Exarchate, agent: AgentId) -> Option<u64> {
    testkit::seen(exarchate, agent).map(|(writes, _)| writes)
}

pub(in crate::exarchate) fn helper(exarchate: &Exarchate) -> (AgentId, Commit) {
    let id = exarchate.allocate().unwrap();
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
    let commit = exarchate.write(spawn, None).unwrap().commits.pop().unwrap();
    (id, commit)
}

#[test]
fn attachment_is_ordered_with_its_cursor_and_certificate() {
    let (_dir, scope, exarchate, first) = start("attachment");
    let root = exarchate.emitter(ROOT);
    let home = scope.child();
    let (child, born) = helper(&exarchate);
    let child_emit = exarchate.emitter(child);
    let child_home = home.child();
    assert!(matches!(
        child_emit.attach_for_test("helper", Some(ROOT), &child_home),
        Err(Unavailable::Ended)
    ));
    assert_eq!(
        [writes(&exarchate, ROOT), writes(&exarchate, child)],
        [None; 2]
    );
    root.attach_for_test("root", None, &home).unwrap();
    assert_eq!(
        [writes(&exarchate, ROOT), writes(&exarchate, child)],
        [Some(1), None]
    );
    root.assert_synced_through(first.number());
    exarchate.certify(born.number()).unwrap();
    child_emit
        .attach_for_test("helper", Some(ROOT), &child_home)
        .unwrap();
    child_emit.transient(Transient::Boundary);
    assert_eq!(
        [writes(&exarchate, ROOT), writes(&exarchate, child)],
        [Some(1), Some(2)],
        "born, then its event"
    );
}

#[test]
fn a_line_is_written_once_with_ordered_participants() {
    let (_dir, scope, exarchate, _) = start("publication");
    let root = exarchate.emitter(ROOT);
    let home = scope.child();
    root.attach_for_test("root", None, &home).unwrap();
    let (child, birth) = helper(&exarchate);
    let child_emit = exarchate.emitter(child);
    exarchate.certify(birth.number()).unwrap();
    child_emit
        .attach_for_test("helper", Some(ROOT), &home.child())
        .unwrap();
    let since = testkit::here(&exarchate);
    let message = post_line(
        child,
        vec![ROOT],
        vec![
            Forensic::SystemNote {
                text: "message".into(),
            }
            .into(),
        ],
    );
    let line = exarchate.write(message, None).unwrap();
    let written = all_commits(&exarchate, Some(since));
    let [first, second] = written.as_slice() else {
        panic!("one line of two participants: {written:?}");
    };
    assert_eq!(first.agent(), child);
    assert_eq!(second.agent(), ROOT);
    assert_eq!(
        (line.commits[0].number(), line.commits[1].number()),
        (first.number(), first.number())
    );
    assert_eq!(second.records().first.locus().seq().index(), 1);
}

#[test]
fn a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree() {
    let (dir, scope, exarchate, head) = start("refusal");
    let root = exarchate.emitter(ROOT);
    let home = scope.child();
    root.attach_for_test("root", None, &home).unwrap();
    let before = exarchate.control(ROOT);
    let settled = LocalControl::JobSettled {
        job: 99.into(),
        stopped: false,
    };
    assert!(matches!(
        exarchate.write_rows(ROOT, rows_of(NonEmpty::one(settled), []), None),
        Err(Unavailable::Failed(_))
    ));
    assert_eq!(before, exarchate.control(ROOT));
    assert_eq!(dir.read(RECORD).unwrap().len() as u64, head.bytes().end);
    assert!(home.is_cancelled());
    assert!(
        root.emit(Forensic::Cancelled).is_err(),
        "a cut root is mute"
    );
    assert_eq!(exarchate.written().unwrap().commit, head.number());
    assert!(!scope.child().is_cancelled());
    assert!(matches!(
        root.fault().unwrap().cause(),
        Cause::Recording(RecordingFailure::Refused(_))
    ));
    assert!(exarchate.health().is_ok());
    assert_eq!(writes(&exarchate, ROOT), Some(1), "only its birth");
}

#[test]
fn a_transcript_needs_its_owners_context_before_writing() {
    let (dir, _scope, exarchate, _) = start("context-witness");
    let root = exarchate.emitter(ROOT);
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
    let commit = exarchate
        .write_rows(ROOT, records(), Some(&mut context))
        .unwrap();
    assert_eq!(&**context.system(), "next");
    assert!(matches!(
        exarchate.write_rows(ROOT, records(), None),
        Err(Unavailable::Failed(_))
    ));
    assert_eq!(exarchate.written().unwrap().commit, commit.number());
    assert!(matches!(
        root.fault().unwrap().cause(),
        Cause::Recording(RecordingFailure::Refused(_))
    ));
}

#[test]
fn reopening_uses_the_scanned_handles_and_cursor() {
    let (dir, scope, exarchate, _) = start("reopen");
    let (child, _) = helper(&exarchate);
    let later = exarchate.emitter(child).emit(Forensic::Cancelled).unwrap();
    drop(exarchate);
    let tree = crate::record::recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let cursor = tree.replay.written();
    let draft = Draft::new(tree.replay, 0);
    let log = draft.install(tree.file).log;
    let exarchate = Exarchate::new(log, &scope);
    exarchate.certify(cursor.commit).unwrap();
    let next = exarchate
        .emitter(ROOT)
        .commit(NonEmpty::one(Forensic::Cancelled.into()))
        .unwrap();
    assert_eq!(next.number(), later.locus().seq().commit() + 1);
    assert_eq!(next.bytes().start, later.locus().bytes().end);
    assert!(exarchate.allocate().unwrap() > child);
}

#[test]
fn a_close_detaches_but_its_line_still_certifies() {
    let (_dir, scope, exarchate, _) = start("detach-at-close");
    let (id, born) = helper(&exarchate);
    exarchate.certify(born.number()).unwrap();
    let child = exarchate.emitter(id);
    let home = scope.child();
    child.attach_for_test("helper", Some(ROOT), &home).unwrap();
    let close = |pre: &PreState<'_>| pre.close(id, Cause::Ended, "closed".into());
    let closed = exarchate.write_built(id, None, 1, close).unwrap();
    let close = closed.commits.into_iter().next().unwrap();
    assert_eq!(child.closed_at(), Some(close.number()));
    assert!(matches!(child.admit(), Err(Unavailable::Ended)));
    assert!(!exarchate.releasable(id));
    child.transient(Transient::Boundary);
    assert_eq!(
        writes(&exarchate, id),
        Some(1),
        "a closed agent tells nothing"
    );
    exarchate.certify(close.number()).unwrap();
    assert!(exarchate.releasable(id));
    let certified = exarchate.live().look(|state| state.cursors.certified);
    assert_eq!(certified.commit, close.number());
}

#[test]
fn certification_ignores_appends_during_a_flush_and_covered_joins_add_no_boundary() {
    let (_dir, _scope, exarchate, _) = start("flush-append");
    let root = exarchate.emitter(ROOT);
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
        let flush = threads.spawn(|| exarchate.certify(first));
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
    exarchate.certify(first).unwrap();
    assert_eq!(root.sync_count(), count + 1);
    root.certify().unwrap();
    assert_eq!(root.sync_count(), count + 2);
    root.assert_synced_through(later);
}

#[test]
fn a_failed_sync_is_sticky_but_a_certified_line_stays_certified() {
    let (_dir, scope, exarchate, head) = start("failed-flush");
    let root = exarchate.emitter(ROOT);
    root.before_sync(|| Err(io::Error::other("injected sync failure")));
    let dirty = root.emit(Forensic::Cancelled).unwrap();
    let Err(Unavailable::Failed(first)) = exarchate.certify(dirty.locus().seq().commit()) else {
        panic!("sync must fail");
    };
    let Err(Unavailable::Failed(again)) = exarchate.certify(dirty.locus().seq().commit()) else {
        panic!("an uncertified line must check health");
    };
    assert!(Arc::ptr_eq(&first, &again));
    exarchate.certify(head.number()).unwrap();
    assert!(scope.child().is_cancelled());
    let certified = exarchate.live().look(|state| state.cursors.certified);
    assert_eq!(certified.commit, head.number());
    assert_eq!(writes(&exarchate, ROOT), None);
}

#[test]
fn a_partial_write_sets_the_exarchate_fault_and_poison_does_not_replace_it() {
    let (dir, scope, exarchate, head) = start("partial-append");
    let root = exarchate.emitter(ROOT);
    let notified = exarchate.notifications();
    root.fail_after(3);
    let Err(Unavailable::Failed(first)) = root.emit(Forensic::Cancelled) else {
        panic!("append must fail");
    };
    assert!(
        exarchate.notifications() > notified,
        "parked owners are woken"
    );
    assert_eq!(dir.read(RECORD).unwrap().len() as u64, head.bytes().end + 3);
    assert!(scope.child().is_cancelled());
    // A write now would succeed, so it is the exarchate that refuses it.
    exarchate.fail_after(usize::MAX);
    let Err(Unavailable::Failed(again)) = root.emit(Forensic::Cancelled) else {
        panic!("a failed exarchate takes no line");
    };
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(dir.read(RECORD).unwrap().len() as u64, head.bytes().end + 3);
    root.poison_append();
    let fault = root.fault().unwrap();
    assert!(Arc::ptr_eq(&first, &fault));
}

#[test]
fn an_unattached_line_is_announced_and_its_certification_after_it() {
    let (_dir, _scope, exarchate) = started("exarchate-cursors");
    let starting = exarchate.written().unwrap();
    let note = Forensic::SystemNote { text: "n".into() };
    let line = exarchate
        .emitter(ROOT)
        .emit(note)
        .unwrap()
        .locus()
        .seq()
        .commit();
    let written = exarchate.written().unwrap();
    assert_eq!(written.commit, line);
    let cursors = || {
        exarchate
            .live()
            .look(|state| (state.cursors.written, state.cursors.certified))
    };
    assert_eq!(cursors(), (written, starting));
    exarchate.certify(line).unwrap();
    assert_eq!(cursors(), (written, written));
    assert_eq!(
        writes(&exarchate, ROOT),
        None,
        "an unattached agent is shown nothing"
    );
}
