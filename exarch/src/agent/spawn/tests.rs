use super::{WORKER_PANIC_PREFIX, attend_test};
use crate::agent::attend::hooks::panic_on_run;
use crate::agent::testkit::*;
use crate::agent::{Agent, TestLaunch};
use crate::bus::Extra;
use crate::bus::{Command, Next, Read, Rewrite, Signal, Then, Unit, commits_after};
use crate::failure::{RecordingFailure, RecordingStage};
use crate::provider::scripted::{Reply, Script};
use crate::record::{
    AgentId, Cause, Control, Forensic, Life, Post, PostId, RECORD, Record, Sender, Status,
    Transcript, Transient, Unavailable, recover,
};
use ral_core::carrier::{Disconnect, Transport as _};
use ral_core::data::FOValue;
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

fn wait_until(reason: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "{reason}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn next(parent: &mut Agent, owing: bool) -> Next<'_> {
    let registry = parent.fleet.registry.clone();
    let root = parent.id();
    let _timeout =
        ral_core::process::arm_callback(WAIT, move || registry.exit_root(root, Cause::Cancelled));
    parent.mailbox.next(owing)
}

fn next_input(parent: &mut Agent) -> (PostId, (Post, Option<Extra>)) {
    let owing = parent.owing();
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = next(parent, owing)
    else {
        panic!("a helper posts a report, taken once no join is queued");
    };
    let Some(Unit::Input { posts, .. }) = hand.front() else {
        panic!("expected a queued report");
    };
    let id = posts.first.0;
    let (_, unit) = hand
        .take(Then::Nothing, vec![], None)
        .unwrap()
        .expect("a queued report");
    (id, single_input(unit))
}

fn next_join(parent: &mut Agent) -> AgentId {
    let Next::Hand(mut hand) = next(parent, true) else {
        panic!("a departing helper queues the join");
    };
    hand.join().unwrap().expect("a queued join")
}

fn open_job(parent: &mut Agent) {
    parent.address().steer("work".into(), None).unwrap();
    let owing = parent.owing();
    assert!(take_job(&mut parent.mailbox, owing).is_some());
}

#[test]
fn a_helper_disconnect_mid_work_replaces_its_engine_and_replies_to_its_parent() {
    let mut parent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "block",
                    "test-clear-block-forever",
                )]))
                .then(Reply::tool_calls(vec![ral_call(
                    "reply",
                    "exarch-agents `reply 'recovered-reply'",
                )])),
        ),
    );
    let engine = Arc::clone(child.engine().identity());
    let recorder = child.seam().clone();
    let helper = launch_child(&mut parent, child, None);
    wait_until("helper did not dispatch its first tool", || {
        commits_after(&recorder, None).iter().any(|commit| {
            matches!(commit.values().as_slice(),
            [Record::Transcript(Transcript::ToolDispatched { id }), ..] if id == "block")
        })
    });
    engine.disconnect(Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(
        ral_core::fact::ConnectionClosed::TransportDropped,
    )));
    let _ = engine.end();
    assert!(matches!(
        next_input(&mut parent).1,
        (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Replied(FOValue::String { value }), .. }))
            if child == helper.id() && value == "recovered-reply"
    ));
    helper.command(Command::Rewrite(Rewrite::Close)).unwrap();
    assert_eq!(next_join(&mut parent), helper.id());
    assert_eq!(
        parent.body.nursery.join(helper.id()),
        [] as [std::string::String; 0]
    );
}

#[test]
fn a_panicking_helper_closes_its_subtree_and_reports_on_one_line() {
    let mut parent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    take_task(&mut child.mailbox);
    let mut grandchild = marshalled_child(&child, "grandchild", "`inherit");
    set_provider(
        &mut grandchild,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "block",
                "test-clear-block-forever",
            )])),
        ),
    );
    let feed = observe(&parent);
    let grandchild = launch_child(&mut child, grandchild, None);
    wait_until("grandchild did not start work", || {
        grandchild
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_some()
    });
    panic_on_run(&child);
    let recorder = child.seam().clone();
    let helper = launch_child(&mut parent, child, None);
    assert_eq!(
        parent.body.nursery.join(helper.id()),
        [] as [std::string::String; 0]
    );
    assert!(!grandchild.is_live());
    assert!(
        parent.fleet.registry.name("grandchild").is_ok(),
        "the grandchild was joined and retired"
    );

    assert_eq!(next_join(&mut parent), helper.id());
    let (post, report) = next_input(&mut parent);
    let (
        Post {
            sender: Sender::Report { child: id },
            ..
        },
        Some(Extra::Ended {
            outcome: Status::Failed(Cause::Panicked(text)),
            ..
        }),
    ) = report
    else {
        panic!("the helper's panic reaches its parent");
    };
    assert_eq!(id, helper.id());
    assert!(text.starts_with(WORKER_PANIC_PREFIX));
    assert_eq!(
        helper
            .inspect(|view| (view.report().cloned(), view.owes()))
            .unwrap(),
        (Some(Status::Failed(Cause::Panicked(text.clone()))), false)
    );

    let signals = feed.rx().drain_pending();
    let close = signals
        .iter()
        .find_map(|signal| match signal {
            Signal::Commit(slices) if slices.first.number() == post.get() => Some(slices),
            _ => None,
        })
        .expect("one publication for the descendant close, helper close and report");
    let [helper_close, parent_report] = close.rest.as_slice() else {
        panic!("a three-part decision");
    };
    let descendant_close = &close.first;
    assert_eq!(descendant_close.agent(), grandchild.id());
    assert!(matches!(
        descendant_close.values().as_slice(),
        [Record::Control(Control::SessionClosed)]
    ));
    assert_eq!(
        grandchild
            .inspect(|view| (view.mail().job(), view.report().cloned()))
            .unwrap(),
        (None, Some(Status::Failed(Cause::Ended)))
    );
    assert_eq!(helper_close.agent(), helper.id());
    assert!(matches!(helper_close.values().as_slice(), [
        Record::Control(Control::Status { status: Status::Failed(Cause::Panicked(error)) }),
        Record::Control(Control::SessionClosed),
    ] if *error == text));
    assert_eq!(parent_report.agent(), parent.id());
    assert!(matches!(parent_report.values().as_slice(), [
        Record::Control(Control::Posted(Post { sender: Sender::Report { child }, .. })),
    ] if *child == helper.id()));
    assert_eq!(parent_report.bytes(), helper_close.bytes());
    assert_eq!(
        parent_report.records().first.locus().seq().index(),
        descendant_close.records().iter().count() + helper_close.records().iter().count()
    );

    let on_disk = commits_after(&recorder, None);
    assert_eq!(on_disk.last().unwrap().number(), post.get());
    assert!(
        on_disk
            .iter()
            .flat_map(|commit| commit.records().iter())
            .any(|row| matches!(
                row.value(), Record::Forensic(Forensic::Error { text: error }) if *error == text
            ))
    );
    let answer = parent.ral(
        &parent.mailbox.home().child(),
        "exarch-agents `read 'helper'",
        5,
    );
    assert!(
        answer.failed && answer.text.contains(&text),
        "{}",
        answer.text
    );
    assert!(signals.iter().any(|signal| matches!(signal,
        Signal::Transient(id, Transient::Died { reason: Cause::Panicked(error), failures })
            if *id == helper.id() && *error == text && failures.is_empty())));
}

#[test]
fn a_panicked_helper_without_debt_keeps_its_reply_and_only_queues_join() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child
        .address()
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(matches!(
        next_input(&mut parent).1,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(Extra::Ended { .. })
        )
    ));
    panic_on_run(&child);
    let helper = launch_child(&mut parent, child, None);
    assert_eq!(
        parent.body.nursery.join(helper.id()),
        [] as [std::string::String; 0]
    );
    assert_eq!(next_join(&mut parent), helper.id());
    assert!(parent.mailbox.drain().front().is_none());
    assert!(parent.fleet.log.closed_at(helper.id()).is_some());
    assert!(
        helper
            .inspect(|view| view.mail().life() == Life::Idle
                && matches!(view.report(), Some(Status::Replied(FOValue::Unit))))
            .unwrap()
    );
}

#[test]
fn a_closed_helpers_name_is_reusable_when_died_is_published() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child
        .address()
        .command(Command::Rewrite(Rewrite::Close))
        .unwrap();
    let feed = observe(&parent);
    let helper = launch_child(&mut parent, child, None);
    let deadline = Instant::now() + WAIT;
    loop {
        let signal = feed
            .rx()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("Died is bounded");
        if matches!(signal, Signal::Transient(id, Transient::Died { reason: Cause::Ended, .. }) if id == helper.id())
        {
            assert!(parent.fleet.registry.name("helper").is_ok());
            parent
                .seam()
                .assert_synced_through(parent.fleet.log.closed_at(helper.id()).unwrap());
            break;
        }
    }
    assert_eq!(
        parent.body.nursery.join(helper.id()),
        [] as [std::string::String; 0]
    );
    assert_eq!(next_join(&mut parent), helper.id());
    assert!(matches!(next_input(&mut parent).1,
        (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Failed(Cause::Ended), .. })) if child == helper.id()));
}

#[test]
fn a_latched_writer_failure_is_in_died_and_the_join_result() {
    let agent = trunk(false);
    let feed = observe(&agent);
    agent.seam().fail_after(0);
    let failed = agent.seam().emit(Forensic::SystemNote {
        text: "cannot append".into(),
    });
    assert!(matches!(failed, Err(Unavailable::Failed(_))));
    let teardown = attend_test(agent).unwrap().join().unwrap();
    assert_eq!(teardown.failures.len(), 1);
    assert!(teardown.failures[0].contains("injected record write failure"));
    assert!(
        feed.rx()
            .drain_pending()
            .iter()
            .any(|signal| matches!(signal,
        Signal::Transient(_, Transient::Died { reason: Cause::Recording(_), failures })
            if *failures == teardown.failures))
    );
}

#[test]
fn queued_resources_runs_before_a_failed_rest_sync() {
    let agent = trunk(false);
    let recorder = agent.seam();
    agent
        .address()
        .command(Command::Read(Read::Resources))
        .unwrap();
    let _recorded = recorder
        .emit(Forensic::SystemNote {
            text: "uncertified suffix".into(),
        })
        .unwrap();
    recorder.before_sync(|| Err(std::io::Error::other("rest sync failed")));
    let host = host(agent);
    let deadline = Instant::now() + WAIT;
    let mut observed = false;
    let failures = loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("failed owner terminates");
        match signal {
            Signal::Transient(_, Transient::Resources { .. }) => observed = true,
            Signal::Transient(_, Transient::Died { failures, .. }) => break failures,
            _ => (),
        }
    };
    assert!(observed, "the command runs before the agent parks");
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("rest sync failed"));
    assert_eq!(host.end(), failures);
}

#[test]
fn failed_close_certification_certifies_nothing_new_and_reaches_died_and_join() {
    let agent = trunk(false);
    let feed = observe(&agent);
    let recorder = agent.seam().clone();
    let id = agent.id();
    let post = agent
        .address()
        .command(Command::Rewrite(Rewrite::Close))
        .unwrap();
    let before = recorder.certified();
    assert_eq!(before, post.get());
    let fleet = agent.fleet.clone();
    let paid = recorder.sync_count();
    drop(feed.rx().drain_pending());
    recorder.before_sync(|| Err(std::io::Error::other("close sync failed")));
    let failures = attend_test(agent).unwrap().join().unwrap().failures;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("close sync failed"));
    assert_eq!(
        recorder.sync_count() - paid,
        1,
        "only the close attempts S6"
    );
    let signals = feed.rx().drain_pending();
    assert!(matches!(signals.as_slice(), [..,
        Signal::Commit(slices),
        Signal::Transient(fault_id, Transient::Fault { text }),
        Signal::Transient(died_id, Transient::Died { reason: Cause::Recording(_), failures: reported }),
    ] if slices.rest.is_empty() && slices.first.agent() == id && slices.first.number() == before + 1
        && *fault_id == id && *died_id == id && text.contains("close sync failed") && *reported == failures));
    assert_eq!(recorder.certified(), before);
    let dir = fleet.launch.run_dir();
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
    let fleet = agent.fleet.clone();
    let recorder = agent.seam().clone();
    let id = agent.id();
    let before = recorder.certified();
    let dirty = recorder
        .emit(Forensic::SystemNote {
            text: "unsynced".into(),
        })
        .unwrap();
    let cursor = fleet.log.written().unwrap();
    assert_eq!(cursor.commit, dirty.locus().seq().commit());
    assert!(cursor.commit > before);
    let paid = recorder.sync_count();
    let address = agent.address().clone();
    recorder.before_sync(|| Err(std::io::Error::other("teardown must not flush")));
    drop(agent);
    assert!(!address.is_live());
    assert_eq!(fleet.log.closed_at(id), None);
    assert_eq!(fleet.log.written().unwrap(), cursor);
    assert_eq!(recorder.certified(), before);
    assert_eq!(recorder.sync_count(), paid);
}

#[test]
fn a_cut_helper_retires_while_the_run_flush_is_stalled() {
    use std::sync::mpsc;

    let parent = trunk(false);
    let child = parent.fresh_child_named("cut-before-flush").unwrap();
    let id = child.id();
    let engine = Arc::clone(child.engine().identity());
    let feed = observe(&parent);
    let recorder = parent.seam();
    let _ = recorder
        .emit(Forensic::SystemNote {
            text: "pending flush".into(),
        })
        .unwrap();
    let prefix = parent.run_dir().read(RECORD).unwrap();
    let boundaries = recorder.sync_count();
    let (died, failures) = std::thread::scope(|scope| {
        let (syncing, at_sync) = mpsc::channel();
        let (release, released) = mpsc::channel();
        recorder.before_sync(move || {
            syncing.send(()).unwrap();
            released.recv_timeout(WAIT).map_err(std::io::Error::other)
        });
        let flush = scope.spawn(|| recorder.certify());
        at_sync.recv_timeout(WAIT).unwrap();
        parent
            .fleet
            .registry
            .exit_root(parent.id(), Cause::Cancelled);
        let owner = attend_test(child).unwrap();
        let deadline = Instant::now() + WAIT;
        let died = loop {
            match feed
                .rx()
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Signal::Transient(agent, Transient::Died { reason, failures }))
                    if agent == id =>
                {
                    break Some((reason, failures));
                }
                Err(_) => break None,
                _ => (),
            }
        };
        let _ = release.send(());
        let failures = owner.join().unwrap().failures;
        flush.join().unwrap().unwrap();
        (died, failures)
    });
    assert_eq!(died, Some((Cause::Cancelled, Vec::new())));
    assert_eq!(failures, [] as [String; 0]);
    assert!(engine.session_ended().unwrap().is_some());
    assert_eq!(parent.fleet.log.closed_at(id), None);
    assert_eq!(parent.run_dir().read(RECORD).unwrap(), prefix);
    assert_eq!(recorder.sync_count(), boundaries + 1);
}

#[test]
fn a_panicking_root_cuts_without_certifying_its_error_row() {
    let agent = trunk(false);
    panic_on_run(&agent);
    let recorder = agent.seam().clone();
    let before = recorder.certified();
    let host = host(agent);
    let id = host.children()[0];
    let deadline = Instant::now() + WAIT;
    let failures = loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("root publishes its failure");
        if let Signal::Transient(
            agent,
            Transient::Died {
                reason: Cause::Panicked(text),
                failures,
            },
        ) = signal
        {
            assert_eq!(agent, id);
            assert!(text.starts_with(WORKER_PANIC_PREFIX));
            break failures;
        }
    };
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains(WORKER_PANIC_PREFIX))
    );
    assert_eq!(recorder.certified(), before);
    let commits = commits_after(&recorder, None);
    let last = commits.last().unwrap();
    assert_eq!(last.number(), before + 1);
    assert!(
        matches!(last.values().as_slice(), [Record::Forensic(Forensic::Error { text })]
        if text.starts_with(WORKER_PANIC_PREFIX))
    );
    assert_eq!(recorder.closed_at(), None);
    assert_eq!(host.end(), failures);
}

#[test]
fn an_unwinding_helper_publishes_died_before_its_parent_settles() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    panic_on_run(&child);
    let feed = observe(&parent);
    open_job(&mut parent);
    let helper = launch_child(&mut parent, child, None);
    crate::agent::arrival::join(&mut parent.body, helper.id());
    let id = next_join(&mut parent);
    assert_eq!(id, helper.id());
    let (_, report) = next_input(&mut parent);
    assert!(
        matches!(&report, (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Failed(Cause::Panicked(_)), .. })) if *child == helper.id())
    );
    assert!(
        parent
            .prompt_for_input(&report.0.sender, &report.0.text, report.1.as_ref())
            .is_some()
    );
    assert!(matches!(next(&mut parent, false), Next::Settled { .. }));
    let signals = feed.rx().drain_pending();
    let died = signals.iter().position(|signal| matches!(signal,
        Signal::Transient(id, Transient::Died { reason: Cause::Panicked(_), .. }) if *id == helper.id()
    )).expect("failed terminal outcome");
    let settled = signals.iter().position(|signal| matches!(signal,
        Signal::Commit(slices) if slices.iter().any(|commit| commit.agent() == parent.id() &&
            commit.records().iter().any(|record| matches!(record.value(), Record::Control(Control::JobSettled { .. }))))
    )).expect("parent settlement");
    assert!(died < settled);
}

#[test]
fn a_panic_under_the_run_lock_stops_a_working_helper_without_a_report_or_settlement() {
    let held = HeldWorker::new("test-torn-run-hold");
    let builtins = held.builtins();
    let mut parent = Agent::for_test_with(TestLaunch {
        definitions: dressed(move |runtime| runtime.install_captured_builtins(&builtins)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    let _release = held.release_on_drop();
    let mut child = marshalled_child(&parent, "torn-helper", "`inherit");
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "block",
                "test-torn-run-hold",
            )])),
        ),
    );
    let engine = Arc::clone(child.engine().identity());
    open_job(&mut parent);
    let parent_id = parent.id();
    let parent_job = parent
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    let feed = observe(&parent);
    let helper = launch_child(&mut parent, child, None);
    held.wait_entered();
    let prefix = parent.run_dir().read(RECORD).unwrap();
    let paid = parent.seam().sync_count();
    drop(feed.rx().drain_pending());
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _result = helper.inspect(|_| panic!("panic under the run lock"));
        }))
        .is_err()
    );
    helper.inspect(|_| ()).expect_err("a torn run");
    let fault = parent.seam().fault().expect("the panic ended the run");
    let cause = fault.cause().clone();
    let expected = fault.to_string();
    assert!(matches!(
        cause,
        Cause::Recording(RecordingFailure::Recording {
            stage: RecordingStage::Append,
            ..
        })
    ));
    assert!(!parent.address().is_live());
    assert!(!helper.is_live());
    held.release();
    let failures = parent.body.nursery.join(helper.id());
    assert!(failures.contains(&expected));
    assert!(
        engine.session_ended().unwrap().is_some(),
        "the actual owner's teardown ended its engine"
    );
    assert!(matches!(next(&mut parent, false), Next::Ended));
    assert_eq!(parent.run_dir().read(RECORD).unwrap(), prefix);
    assert_eq!(parent.seam().sync_count(), paid);
    let dir = parent.run_dir();
    let saved = recover::scan(dir.open(RECORD).unwrap(), dir).unwrap();
    assert_eq!(
        saved.replay.control(parent_id).mail().life(),
        Life::Working(parent_job)
    );
    let mail = saved.replay.control(helper.id()).mail();
    assert!(
        matches!(mail.life(), Life::Working(_))
            && mail.owes(Some(parent_id))
            && mail.status().is_none()
    );
    assert!(
        feed.rx()
            .drain_pending()
            .iter()
            .any(|signal| matches!(signal,
        Signal::Transient(id, Transient::Died { reason, failures: reported })
            if *id == helper.id() && *reason == cause && *reported == failures))
    );
}
