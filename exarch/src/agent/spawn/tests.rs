use super::attend_test;
use crate::agent::Agent;
use crate::agent::main_loop::hooks::panic_on_run;
use crate::agent::testkit::*;
use crate::exarchate::UserAction;
use crate::exarchate::all_commits;
use crate::exarchate::{FollowUp, Next, OfferedItem, PostDetail, commits_after};
use crate::failure::{RecordingFailure, RecordingStage, WORKER_PANIC_PREFIX};
use crate::provider::scripted::{Reply, Script};
use crate::record::{
    AgentCommand, AgentId, Cause, Control, Forensic, Life, Memory, Post, PostId, RECORD, Record,
    Sender, Status, Transcript, recover,
};
use ral_core::carrier::Transport as _;
use ral_core::data::FOValue;
use ral_core::test_helper::eventually;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

fn calls(session: &mut Agent, sources: &[&str]) {
    let script = sources.iter().fold(Script::new(), |script, source| {
        script.then(Reply::tool_calls(vec![ral_call("call", source)]))
    });
    set_provider(session, scripted("test-model", script));
}

fn next(parent: &mut Agent) -> Next<'_> {
    let exarchate = parent.fleet.exarchate.clone();
    let root = parent.id();
    let _timeout = ral_core::process::Deadlines::start()
        .expect("deadlines")
        .arm(WAIT, move || exarchate.exit_root(root, Cause::Cancelled));
    parent.mailbox.next()
}

/// The next report: its post, its helper and what it says.
fn next_report(parent: &mut Agent) -> (PostId, AgentId, Status<FOValue>) {
    let exarchate = std::sync::Arc::clone(&parent.fleet.exarchate);
    let Next::Take {
        mut offered,
        exchange: _exchange,
    } = next(parent)
    else {
        panic!("a helper posts a report, taken once no join is queued");
    };
    let Some(OfferedItem::Input { posts, .. }) = offered.front() else {
        panic!("expected a queued report");
    };
    let id = posts.first.0;
    let (_, unit) = offered
        .take(FollowUp::Nothing, vec![], None)
        .unwrap()
        .unwrap();
    let (
        Post {
            sender: Sender::Report { child },
            ..
        },
        Some(PostDetail::Ended(_)),
    ) = single_input(unit)
    else {
        panic!("expected a report");
    };
    (id, child, ended(&exarchate, child))
}

fn next_join(parent: &mut Agent) -> AgentId {
    let Next::Command { mut offered, .. } = next(parent) else {
        panic!("a departing helper queues the join");
    };
    offered.join().unwrap().expect("a queued join")
}

fn open_job(parent: &mut Agent) {
    parent.address().say("work").unwrap();
    assert!(take_job(&mut parent.mailbox).is_some());
}

#[test]
fn a_helper_disconnect_mid_work_replaces_its_engine_and_replies_to_its_parent() {
    let mut parent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    calls(
        &mut child,
        &[
            "test-clear-block-forever",
            "exarch-agents `reply 'recovered'",
        ],
    );
    let engine = Arc::clone(child.engine().identity());
    let recorder = child.emitter().clone();
    let helper = launch_child(&parent, child, None);
    let dispatched = || {
        let commits = commits_after(&recorder, None);
        let ran = |r: &&Record| matches!(r, Record::Transcript(Transcript::ToolDispatched { .. }));
        let any = commits.iter().flat_map(|c| c.values()).any(|r| ran(&r));
        any.then_some(())
    };
    eventually(WAIT, dispatched).expect("the helper dispatches its first call");
    engine.disconnect(dropped());
    let _ = engine.end();
    let recovered = Status::Replied(FOValue::String {
        value: "recovered".into(),
    });
    let (_, child, outcome) = next_report(&mut parent);
    assert_eq!((child, outcome), (helper.id(), recovered));
    helper
        .act(UserAction::Command(AgentCommand::Dismiss))
        .unwrap();
    assert_eq!(next_join(&mut parent), helper.id());
    assert_eq!(join_one(&parent.fleet, helper.id()), [] as [String; 0]);
}

/// The helper's end is one decision: its working helper closed, its own
/// failure, and the parent's report, all told before the parent settles.
#[test]
fn a_panicking_helper_closes_its_subtree_and_reports_on_one_line() {
    let mut parent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    take_task(&mut child.mailbox);
    let mut grandchild = marshalled_child(&child, "grandchild", "`inherit");
    calls(&mut grandchild, &["test-clear-block-forever"]);
    let exarchate = parent.fleet.exarchate.clone();
    let since = here(&exarchate);
    open_job(&mut parent);
    let grandchild = launch_child(&child, grandchild, None);
    let working = || grandchild.inspect(|view| view.mail().job()).unwrap();
    eventually(WAIT, working).expect("the grandchild starts work");
    panic_on_run(&child);
    let recorder = child.emitter().clone();
    let helper = launch_child(&parent, child, None);
    assert_eq!(join_one(&parent.fleet, helper.id()), [] as [String; 0]);
    assert!(!grandchild.is_live());
    // Told before the parent takes its next step, which settles its job.
    let (reason, failures) = until_died(&exarchate, helper.id());
    let settles = |r: &Record| matches!(r, Record::Control(Control::JobSettled { .. }));
    assert!(
        !rows(all_commits(&exarchate, Some(since)))
            .iter()
            .any(settles)
    );
    assert!(
        parent.fleet.exarchate.name("grandchild").is_ok(),
        "the grandchild was joined and retired"
    );

    assert_eq!(next_join(&mut parent), helper.id());
    let (post, id, outcome) = next_report(&mut parent);
    let Status::Failed(Cause::Panicked(text)) = &outcome else {
        panic!("the helper's panic reaches its parent, got {outcome:?}");
    };
    assert_eq!(id, helper.id());
    assert!(text.starts_with(WORKER_PANIC_PREFIX));
    let told = helper.inspect(|view| (view.report().cloned(), view.owes()));
    assert_eq!(told.unwrap(), (Some(outcome.clone()), false));
    assert!(matches!(next(&mut parent), Next::Settled));

    let commits = all_commits(&exarchate, Some(since));
    let line: Vec<_> = commits
        .iter()
        .filter(|c| c.number() == post.get())
        .collect();
    let [first, rest @ ..] = line.as_slice() else {
        panic!("one line for both closes and the report");
    };
    let [helper_close, parent_report] = rest else {
        panic!("a three-part decision");
    };
    assert_eq!(
        [first.agent(), helper_close.agent(), parent_report.agent()],
        [grandchild.id(), helper.id(), parent.id()]
    );
    assert!(matches!(
        first.values().as_slice(),
        [Record::Control(Control::SessionClosed)]
    ));
    assert!(matches!(helper_close.values().as_slice(), [
        Record::Control(Control::Status { status: Status::Failed(Cause::Panicked(error)) }),
        Record::Control(Control::SessionClosed),
    ] if error == text));
    assert!(matches!(parent_report.values().as_slice(), [
        Record::Control(Control::Posted(Post { sender: Sender::Report { child }, .. })),
    ] if *child == helper.id()));
    assert_eq!(parent_report.bytes(), helper_close.bytes());

    let on_disk = commits_after(&recorder, None);
    assert_eq!(on_disk.last().unwrap().number(), post.get());
    assert!(on_disk.iter().flat_map(|commit| commit.values()).any(
        |row| matches!(row, Record::Forensic(Forensic::Error { text: error }) if error == text)
    ));
    assert!(matches!(&reason, Cause::Panicked(error) if error == text));
    assert_eq!(failures, [] as [String; 0]);
    assert!(
        commits
            .iter()
            .any(|commit| commit.agent() == parent.id()
                && commit.values().iter().any(|r| settles(r)))
    );
}

#[test]
fn a_panicked_helper_without_debt_keeps_its_reply_and_only_queues_join() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    let reply = Status::Replied(FOValue::Unit);
    child.mailbox.deliver_report(reply.clone()).unwrap();
    assert_eq!(next_report(&mut parent).2, reply);
    panic_on_run(&child);
    let helper = launch_child(&parent, child, None);
    assert_eq!(join_one(&parent.fleet, helper.id()), [] as [String; 0]);
    assert_eq!(next_join(&mut parent), helper.id());
    assert!(parent.mailbox.drain().unwrap().front().is_none());
    assert!(parent.fleet.exarchate.closed_at(helper.id()).is_some());
    let ended = helper.inspect(|view| (view.mail().life(), view.report().cloned()));
    assert_eq!(ended.unwrap(), (Life::Idle, Some(reply)));
}

#[test]
fn a_closed_helpers_name_is_reusable_when_died_is_published() {
    let mut parent = trunk(false);
    let child = parent.fresh_child_named("helper").unwrap();
    let dismiss = AgentCommand::Dismiss;
    child.address().act(UserAction::Command(dismiss)).unwrap();
    let helper = launch_child(&parent, child, None);
    let (reason, _) = until_died(&parent.fleet.exarchate, helper.id());
    assert_eq!(reason, Cause::Ended);
    assert!(parent.fleet.exarchate.name("helper").is_ok());
    let closed = parent.fleet.exarchate.closed_at(helper.id()).unwrap();
    parent.emitter().assert_synced_through(closed);
    assert_eq!(join_one(&parent.fleet, helper.id()), [] as [String; 0]);
    assert_eq!(next_join(&mut parent), helper.id());
    let (_, id, outcome) = next_report(&mut parent);
    assert_eq!((id, outcome), (helper.id(), Status::Failed(Cause::Ended)));
}

/// An exarchate whose writer failed before its agent starts, or whose sync fails as it
/// quiesces, tells the failure in `Died` and to whoever joins.
#[test]
fn a_recording_failure_before_the_start_or_once_quiesced_reaches_died_and_the_join() {
    for (quiesced, says) in [
        (false, "injected record write failure"),
        (true, "quiesced sync failed"),
    ] {
        let agent = trunk(false);
        let id = agent.id();
        let exarchate = agent.fleet.exarchate.clone();
        let recorder = agent.emitter();
        let text = "uncertified suffix".into();
        if quiesced {
            let _ = recorder.emit(Forensic::SystemNote { text }).unwrap();
            recorder.before_sync(move || Err(std::io::Error::other(says)));
        } else {
            recorder.fail_after(0);
            assert!(recorder.emit(Forensic::SystemNote { text }).is_err());
        }
        // Joined elsewhere, so that an owner which never ends fails the test.
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(attend_test(agent).unwrap().join()));
        let joined = told.recv_timeout(WAIT).expect("the owner ends");
        assert!(
            matches!(joined.as_slice(), [failure] if failure.contains(says)),
            "{joined:?}"
        );
        let (reason, failures) = until_died(&exarchate, id);
        assert!(matches!(reason, Cause::Recording(_)), "{reason:?}");
        assert_eq!(failures, joined);
    }
}

#[test]
fn failed_close_certification_certifies_nothing_new_and_reaches_died_and_join() {
    let mut first = trunk(false);
    let agent = human_child(&mut first, Memory::Amnemon, None).unwrap();
    let recorder = agent.emitter().clone();
    let id = agent.id();
    let post = agent
        .address()
        .act(UserAction::Command(AgentCommand::Dismiss))
        .unwrap();
    let before = recorder.certified();
    assert_eq!(before, post.get());
    let fleet = agent.fleet.clone();
    let paid = recorder.sync_count();
    let since = here(&fleet.exarchate);
    recorder.before_sync(|| Err(std::io::Error::other("close sync failed")));
    let failures = attend_test(agent).unwrap().join();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("close sync failed"));
    assert_eq!(
        recorder.sync_count() - paid,
        1,
        "only the close attempts S6"
    );
    let close = only_commit(&fleet.exarchate, since);
    assert_eq!((close.agent(), close.number()), (id, before + 1));
    let (reason, reported) = until_died(&fleet.exarchate, id);
    assert!(matches!(reason, Cause::Recording(_)), "{reason:?}");
    assert_eq!(reported, failures);
    let (_, vitals) = seen(&fleet.exarchate, id).expect("its death is told");
    let fault = vitals.fault.expect("its fault is told");
    assert!(fault.contains("close sync failed"), "{fault}");
    assert_eq!(recorder.certified(), before);
    let dir = fleet.launch.dir();
    let saved = recover::scan(dir.open(RECORD).unwrap(), dir).unwrap();
    assert_eq!(
        saved.replay.written().commit,
        before + 1,
        "no appended teardown line"
    );
    assert!(!saved.replay.forest().get(id).unwrap().is_open());
}

#[test]
fn dropping_an_open_owner_neither_closes_nor_flushes_its_dirty_tail() {
    let agent = trunk(false);
    let (fleet, address, id) = (agent.fleet.clone(), agent.address().clone(), agent.id());
    let recorder = agent.emitter().clone();
    let text = "unsynced".into();
    let _ = recorder.emit(Forensic::SystemNote { text }).unwrap();
    let state = || {
        let cursor = fleet.exarchate.written().unwrap();
        (cursor, recorder.certified(), recorder.sync_count())
    };
    let before = state();
    assert!(before.0.commit > before.1);
    recorder.before_sync(|| Err(std::io::Error::other("teardown must not flush")));
    drop(agent);
    assert!(!address.is_live());
    assert_eq!(fleet.exarchate.closed_at(id), None);
    assert_eq!(state(), before);
}

#[test]
fn a_cut_helper_retires_while_the_log_flush_is_stalled() {
    use std::sync::mpsc;

    let parent = trunk(false);
    let child = parent.fresh_child_named("cut-before-flush").unwrap();
    let id = child.id();
    let engine = Arc::clone(child.engine().identity());
    let recorder = parent.emitter();
    let text = "pending flush".into();
    let _ = recorder.emit(Forensic::SystemNote { text }).unwrap();
    let prefix = parent.dir().read(RECORD).unwrap();
    let boundaries = recorder.sync_count();
    std::thread::scope(|scope| {
        let (syncing, at_sync) = mpsc::channel();
        let (release, released) = mpsc::channel();
        recorder.before_sync(move || {
            syncing.send(()).unwrap();
            released
                .recv_timeout(WAIT * 2)
                .map_err(std::io::Error::other)
        });
        let flush = scope.spawn(|| recorder.certify());
        at_sync.recv_timeout(WAIT).unwrap();
        let exarchate = &parent.fleet.exarchate;
        exarchate.exit_root(parent.id(), Cause::Cancelled);
        let owner = attend_test(child).unwrap();
        let (reason, failures) = until_died(exarchate, id);
        assert_eq!((reason, failures), (Cause::Cancelled, vec![]));
        release.send(()).unwrap();
        assert_eq!(owner.join(), [] as [String; 0]);
        flush.join().unwrap().unwrap();
    });
    assert!(engine.session_ended().unwrap().is_some());
    assert_eq!(parent.fleet.exarchate.closed_at(id), None);
    assert_eq!(parent.dir().read(RECORD).unwrap(), prefix);
    assert_eq!(recorder.sync_count(), boundaries + 1);
}

#[test]
fn a_panicking_root_cuts_without_certifying_its_error_row() {
    let agent = trunk(false);
    panic_on_run(&agent);
    let recorder = agent.emitter().clone();
    let before = recorder.certified();
    let host = host(agent);
    let (reason, failures) = until_died(&host.fleet().exarchate, host.children()[0]);
    assert!(
        matches!(&reason, Cause::Panicked(text) if text.starts_with(WORKER_PANIC_PREFIX)),
        "{reason:?}"
    );
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains(WORKER_PANIC_PREFIX))
    );
    assert_eq!(recorder.certified(), before);
    let last = commits_after(&recorder, None).pop().unwrap();
    assert_eq!(last.number(), before + 1);
    assert!(
        matches!(last.values().as_slice(), [Record::Forensic(Forensic::Error { text })]
        if text.starts_with(WORKER_PANIC_PREFIX))
    );
    assert_eq!(recorder.closed_at(), None);
    assert_eq!(host.end(), failures);
}

#[test]
fn a_panic_under_the_exarchate_lock_stops_a_working_helper_without_a_report_or_settlement() {
    let held = HeldWorker::new("test-torn-exarchate-hold");
    let builtins = held.builtins();
    let mut parent = dressed_trunk(move |runtime| runtime.install_captured_builtins(&builtins));
    let _release = held.release_on_drop();
    let mut child = marshalled_child(&parent, "torn-helper", "`inherit");
    calls(&mut child, &["test-torn-exarchate-hold"]);
    let engine = Arc::clone(child.engine().identity());
    open_job(&mut parent);
    let parent_job = parent.address().inspect(|view| view.mail().job());
    let parent_job = parent_job.unwrap().unwrap();
    let helper = launch_child(&parent, child, None);
    held.wait_entered();
    let prefix = parent.dir().read(RECORD).unwrap();
    let paid = parent.emitter().sync_count();
    let poison = || helper.inspect(|_| panic!("panic under the exarchate's lock"));
    assert!(catch_unwind(AssertUnwindSafe(poison)).is_err());
    let fault = parent
        .emitter()
        .fault()
        .expect("the panic ended the exarchate");
    let expected = fault.to_string();
    assert!(matches!(
        fault.cause(),
        Cause::Recording(RecordingFailure::Recording {
            stage: RecordingStage::Append,
            ..
        })
    ));
    assert!(!parent.address().is_live() && !helper.is_live());
    held.release();
    let failures = join_one(&parent.fleet, helper.id());
    assert!(failures.contains(&expected));
    assert!(
        engine.session_ended().unwrap().is_some(),
        "the owner's teardown ended its engine"
    );
    assert!(matches!(next(&mut parent), Next::Ended));
    assert_eq!(parent.dir().read(RECORD).unwrap(), prefix);
    assert_eq!(parent.emitter().sync_count(), paid);
    let dir = parent.dir();
    let saved = recover::scan(dir.open(RECORD).unwrap(), dir).unwrap();
    assert_eq!(
        saved.replay.control(parent.id()).mail().life(),
        Life::Working(parent_job)
    );
    let mail = saved.replay.control(helper.id()).mail();
    assert!(matches!(mail.life(), Life::Working(_)));
    assert!(mail.owes(Some(parent.id())) && mail.status().is_none());
    let (reason, reported) = until_died(&parent.fleet.exarchate, helper.id());
    assert_eq!((&reason, reported), (fault.cause(), failures));
}
