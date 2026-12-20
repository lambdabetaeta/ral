use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::*;
use crate::bus::{Input, Next, Rest, Signal, Then, Unit};
use crate::provider::scripted::{Reply, Script};
use crate::record::{AgentId, PostId, RECORD, Record, read_records};
use ral_core::carrier::{Disconnect, Transport as _};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_until(reason: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "{reason}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn next_input(parent: &mut Agent) -> (PostId, Input) {
    let handle = parent.handle();
    let _timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || handle.end());
    let rest = parent.rest();
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = parent.mailbox.next(rest)
    else {
        panic!("a helper posts a report before it queues the join");
    };
    let Some((_, Unit::Input(inputs))) = hand.take(Then::Nothing, vec![]).unwrap() else {
        panic!("expected a queued report");
    };
    assert!(inputs.rest.is_empty());
    inputs.first
}

fn next_join(parent: &mut Agent) -> AgentId {
    let handle = parent.handle();
    let _timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || handle.end());
    let Next::Hand(mut hand) = parent.mailbox.next(Rest { pending: true }) else {
        panic!("a departing helper queues the join");
    };
    hand.join().unwrap().expect("a queued join")
}

fn open_job(parent: &mut Agent) {
    parent.handle().steer("work".into(), None).unwrap();
    let rest = parent.rest();
    assert!(take_job(&mut parent.mailbox, rest).is_some());
}

#[test]
fn a_helper_disconnect_mid_work_replaces_its_engine_and_replies_to_its_parent() {
    let mut parent = Agent::for_test_with(TestLaunch {
        definitions: dressed(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS)),
        ..TestLaunch::new("system")
    })
    .unwrap();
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
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    let helper = launch_child(&mut parent, child, Some("work".into()), &emit);
    wait_until("helper did not start work", || {
        helper.status().unwrap().job.is_some()
    });
    engine.disconnect(Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(
        ral_core::fact::ConnectionClosed::TransportDropped,
    )));
    let _ = engine.end();
    assert!(matches!(
        next_input(&mut parent).1,
        Input::Child {
            id,
            status: ChildStatus::Replied(ral_core::data::FOValue::String { value }),
            ..
        } if id == helper.id() && value == "recovered-reply"
    ));
    helper.end();
    assert_eq!(next_join(&mut parent), helper.id());
    assert_eq!(parent.body.nursery.join(helper.id()), Vec::<String>::new());
}

#[test]
fn panic_in_run_joins_a_working_helper_then_reports_failure_and_queues_join() {
    let mut parent = Agent::for_test_with(TestLaunch {
        definitions: dressed(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    take_task(&child.handle(), &mut child.mailbox);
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
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    let grandchild = launch_child(&mut child, grandchild, Some("work".into()), &emit);
    wait_until("grandchild did not start work", || {
        grandchild.status().unwrap().job.is_some()
    });
    crate::agent::attend::hooks::panic_on_run(child.id());
    let home = child.mailbox.home();
    child
        .handle()
        .0
        .address
        .after_report_commit(move || assert!(home.is_cancelled()));
    let log = child.log_dir().path().join(RECORD);
    let helper = launch_child(&mut parent, child, None, &emit);
    let failures = parent.body.nursery.join(helper.id());
    assert_eq!(failures.len(), 1);
    assert!(failures[0].starts_with(WORKER_PANIC_PREFIX));
    assert!(!grandchild.is_live());
    assert!(
        parent.fleet.registry.resolve("grandchild").is_none(),
        "unwind joined the working helper before returning"
    );
    assert!(
        matches!(next_input(&mut parent).1, Input::Child { id, status: ChildStatus::Failed(reason), .. } if id == helper.id() && matches!(&reason, crate::record::ChildFailure::Panicked(text) if text.starts_with(WORKER_PANIC_PREFIX)))
    );
    assert_eq!(next_join(&mut parent), helper.id());
    assert!(
        matches!(helper.status().unwrap().report, Some(ChildStatus::Failed(reason)) if matches!(&reason, crate::record::ChildFailure::Panicked(text) if text.starts_with(WORKER_PANIC_PREFIX)))
    );
    assert!(!helper.status().unwrap().owes);
    assert_eq!(
        read_records(&log)
            .unwrap()
            .iter()
            .filter(|record| matches!(
                record,
                Record::Control(crate::record::Control::Status { .. })
            ))
            .count(),
        1
    );
    let answer = parent.ral(
        &parent.mailbox.home().child(),
        "exarch-agents `read 'helper'",
        5,
        &emit,
    );
    assert!(
        answer.failed,
        "a departed failure is an actionable enquiries refusal: {}",
        answer.text
    );
    assert!(
        read_records(&log)
            .unwrap()
            .iter()
            .any(|record| matches!(record,
                Record::Forensic(Forensic::Error { text }) if text.starts_with(WORKER_PANIC_PREFIX)
            ))
    );
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).any(|signal| matches!(signal,
            Signal::Transient(id, Transient::Died { failures: reported })
                if id == helper.id() && reported == failures
        ))
    );
}

#[test]
fn a_panicked_helper_that_no_longer_owes_its_parent_only_queues_join() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    child.report(ChildStatus::Replied(ral_core::data::FOValue::Unit));
    assert!(matches!(next_input(&mut parent).1, Input::Child { .. }));
    crate::agent::attend::hooks::panic_on_run(child.id());
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    let helper = launch_child(&mut parent, child, None, &emit);
    let failures = parent.body.nursery.join(helper.id());
    assert_eq!(failures.len(), 1);
    assert_eq!(next_join(&mut parent), helper.id());
    assert!(parent.mailbox.drain().front().is_none());
    assert!(matches!(
        helper.status().unwrap().report,
        Some(ChildStatus::Failed(_))
    ));
}

#[test]
fn the_name_leaves_the_directory_before_died_is_published() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    child.handle().end();
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    let helper = launch_child(&mut parent, child, None, &emit);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let signal = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("Died is bounded");
        if matches!(signal, Signal::Transient(id, Transient::Died { .. }) if id == helper.id()) {
            assert!(parent.fleet.registry.resolve("helper").is_none());
            break;
        }
    }
    assert!(matches!(next_input(&mut parent).1, Input::Child { .. }));
    assert_eq!(next_join(&mut parent), helper.id());
    assert_eq!(parent.body.nursery.join(helper.id()), Vec::<String>::new());
}

#[test]
fn final_session_end_writer_failure_is_in_died_and_the_join_result() {
    let mut agent = trunk(false);
    let recorder = agent.recorder();
    let handle = agent.handle();
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, agent.id());
    let mut terminal = Terminal {
        emit,
        handle,
        recorder: recorder.clone(),
        completion: None,
    };
    let teardown = agent.teardown();
    recorder.fail_after(0);
    drop(agent);
    let teardown = terminal.complete(teardown);
    assert_eq!(teardown.failures.len(), 1);
    assert!(teardown.failures[0].contains("injected record write failure"));
    drop(terminal);
    let signals = rx.drain_pending();
    assert!(signals.iter().any(|signal| matches!(signal,
        Signal::Transient(_, Transient::Died { failures }) if *failures == teardown.failures
    )));
}

#[test]
fn queued_resources_runs_before_a_failed_rest_sync() {
    let agent = trunk(false);
    let recorder = agent.recorder();
    agent
        .handle()
        .0
        .address
        .command(crate::bus::Command::Read(crate::bus::Read::Resources))
        .unwrap();
    let _recorded = recorder
        .emit(Forensic::SystemNote {
            text: "uncertified suffix".into(),
        })
        .unwrap();
    recorder.before_sync(|| Err(std::io::Error::other("rest sync failed")));
    let host = host(agent);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut observed = false;
    let failures = loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("failed owner terminates");
        match signal {
            Signal::Transient(_, Transient::Resources { .. }) => observed = true,
            Signal::Transient(_, Transient::Died { failures }) => break failures,
            _ => (),
        }
    };
    assert!(observed, "the command runs before the agent parks");
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("rest sync failed"));
    assert_eq!(host.end(), failures);
}

#[test]
fn final_sync_failure_keeps_the_old_watermark_and_reaches_died_and_join() {
    let agent = trunk(false);
    let recorder = agent.recorder();
    agent
        .handle()
        .0
        .address
        .command(crate::bus::Command::Rewrite(crate::bus::Rewrite::Close))
        .unwrap();
    let before = recorder.reader().since(None).unwrap().1;
    assert!(before > 0);
    recorder.before_sync(|| Err(std::io::Error::other("terminal sync failed")));
    let host = host(agent);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut announced = false;
    let failures = loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("terminal sync failure is published");
        match signal {
            Signal::Synced { through, .. } => assert!(through <= before),
            Signal::Transient(_, Transient::Fault { text }) => {
                assert!(text.contains("terminal sync failed"));
                announced = true;
            }
            Signal::Transient(_, Transient::Died { failures }) => break failures,
            _ => {}
        }
    };
    assert!(announced);
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("terminal sync failed"));
    let (_, synced, commits) = recorder.reader().since(None).unwrap();
    assert_eq!(synced, before, "failed certification advances nothing");
    let commits = commits.collect::<Result<Vec<_>, _>>().unwrap();
    assert!(commits.last().unwrap().number() > before);
    assert!(
        commits
            .last()
            .unwrap()
            .records()
            .iter()
            .any(|record| matches!(record.value(), Record::Forensic(Forensic::SessionEnded)))
    );
    assert_eq!(host.end(), failures);
}

#[test]
fn discard_certifies_session_ended_after_destruction() {
    let agent = trunk(false);
    let fleet = agent.fleet.clone();
    let recorder = agent.recorder();
    assert_eq!(agent.discard(), [] as [String; 0]);
    let (_, synced, commits) = recorder.reader().since(None).unwrap();
    let commits = commits.collect::<Result<Vec<_>, _>>().unwrap();
    let last = commits.last().unwrap();
    assert!(
        last.records()
            .iter()
            .any(|record| matches!(record.value(), Record::Forensic(Forensic::SessionEnded)))
    );
    assert_eq!(synced, last.number());
    assert!(recorder.reader().snapshot().is_ok());
    drop(fleet);
}

#[test]
fn an_uncompleted_terminal_cannot_publish_success() {
    let agent = trunk(false);
    let (tx, rx) = crate::bus::channel();
    let terminal = Terminal {
        emit: Emitter::new(tx, agent.id()),
        handle: agent.handle(),
        recorder: agent.recorder(),
        completion: None,
    };
    drop(terminal);
    assert!(
        matches!(rx.try_recv().unwrap(), Signal::Transient(_, Transient::Died { failures }) if !failures.is_empty())
    );
}

#[test]
fn an_unwinding_helper_publishes_failure_before_its_parent_settles() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    crate::agent::attend::hooks::panic_on_run(child.id());
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    parent.couple(&emit);
    open_job(&mut parent);
    let helper = launch_child(&mut parent, child, None, &emit);
    let child_report = next_input(&mut parent);
    assert!(
        matches!(&child_report.1, Input::Child { id, status: ChildStatus::Failed(_), .. } if *id == helper.id())
    );
    assert!(crate::agent::arrival::admit(&parent.body.nursery, &child_report.1, &[]).is_some());
    let id = next_join(&mut parent);
    assert_eq!(id, helper.id());
    crate::agent::arrival::join(&mut parent.body, id);
    assert!(matches!(
        parent.mailbox.next(Rest { pending: false }),
        Next::Settled { .. }
    ));
    let signals = rx.drain_pending();
    let died = signals.iter().position(|signal| matches!(signal,
        Signal::Transient(id, Transient::Died { failures }) if *id == helper.id() && !failures.is_empty()
    )).expect("failed terminal outcome");
    let settled = signals.iter().position(|signal| matches!(signal,
        Signal::Commit(id, commit) if *id == parent.id() && commit.records().iter().any(|record| matches!(record.value(), Record::Control(crate::record::Control::JobSettled { .. })))
    )).expect("parent settlement");
    assert!(died < settled);
}

#[test]
fn a_poisoned_helper_owner_tears_down_delivers_one_failure_and_lets_the_parent_settle() {
    let mut parent = Agent::for_test_with(TestLaunch {
        definitions: dressed(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    let mut child = marshalled_child(&parent, "poisoned-helper", "`inherit");
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "block",
                "test-clear-block-forever",
            )])),
        ),
    );
    let handle = child.handle();
    let engine = Arc::clone(child.engine().identity());
    open_job(&mut parent);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    let helper = launch_child(&mut parent, child, Some("work".into()), &emit);
    wait_until("helper did not start", || {
        handle.status().unwrap().job.is_some()
    });
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _result = handle
                .0
                .address
                .transact(|_| panic!("poison the live helper cell"));
        }))
        .is_err()
    );
    let expected = format!(
        "session ended because agent {}'s state cell is poisoned; a thread panicked inside the agent's transaction, so its state may no longer match its log; resuming the run rebuilds its state from the log",
        handle.id()
    );
    assert_eq!(
        handle.status().err().expect("poisoned status").to_string(),
        expected
    );
    wait_until("poisoned helper failed to depart", || {
        parent
            .handle()
            .0
            .address
            .source_depths()
            .iter()
            .any(|(source, depth)| source.to_string() == "agent" && *depth == 2)
    });
    assert!(!helper.is_live());
    assert!(
        engine.session_ended().unwrap().is_some(),
        "the actual owner's teardown ended its engine"
    );
    assert!(
        matches!(next_input(&mut parent).1, Input::Child { id, status: ChildStatus::Failed(reason), .. } if id == helper.id() && reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(handle.status().err().expect("poisoned status").failure())))
    );
    assert_eq!(next_join(&mut parent), helper.id());
    crate::agent::arrival::join(&mut parent.body, helper.id());
    assert!(!parent.body.nursery.holds(helper.id()));
    let rest = parent.rest();
    assert!(!rest.pending);
    assert!(matches!(
        parent.mailbox.next(rest),
        Next::Settled { stopped: false, .. }
    ));
    assert!(
        parent.mailbox.drain().front().is_none(),
        "no second failure delivery"
    );
    assert!(
        parent
            .body
            .failures
            .iter()
            .any(|failure| failure == &expected)
    );
}
