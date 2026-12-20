//! Reports, follow-ups, quiet human work, Stop and structured teardown.

use super::*;
use crate::agent::Admission;
use crate::agent::arrival::join;
use crate::agent::nursery::Joined;
use crate::bus::View;
use crate::bus::{Refused, Source};
use crate::record::{ChildStatus, RECORD, read_records};
use std::sync::Arc;

fn next_child(parent: &mut Agent) -> (crate::record::AgentId, ChildStatus) {
    let handle = parent.address().clone();
    let _timeout =
        ral_core::process::arm_callback(Duration::from_secs(10), move || handle.end_life());
    let Some(Input::Child { id, status, .. }) = next_input(parent) else {
        panic!("the parent's next input is its helper's report");
    };
    (id, status)
}

fn next_join(parent: &mut Agent) -> crate::record::AgentId {
    let Next::Hand(mut hand) = parent.mailbox.next(parent.owing()) else {
        panic!("the parent's next item is its helper's join");
    };
    hand.join().unwrap().expect("a queued join")
}

#[test]
fn a_returned_helper_accepts_a_second_human_message_without_focus() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new().then(reply("1")).then(reply("2")),
        ),
    );
    let helper = launch_child(&mut parent, child, Some("first task".into()));
    wait_until("initial report", || {
        helper
            .inspect(|view| !view.working() && view.report().is_some())
            .unwrap()
    });
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Replied(FOValue::Int { value: 1 }))
    ));
    helper.steer("second task".into(), None).unwrap();
    wait_until("human follow-up report", || {
        helper
            .inspect(|view| {
                !view.working()
                    && view.report() == Some(&ChildStatus::Replied(FOValue::Int { value: 2 }))
            })
            .unwrap()
    });
    assert!(
        parent.mailbox.drain().front().is_none(),
        "human follow-ups owe the parent nothing"
    );
    assert_eq!(parent.body.nursery.dismiss_all(), Vec::<String>::new());
}

#[test]
fn helper_idle_limits_rest_not_work() {
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = Duration::from_millis(25);
    launch.definitions = dressed(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let mut parent = Agent::for_test_with(launch).unwrap();
    let mut child = marshalled_child(&parent, "helper", "`inherit");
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
    let helper = launch_child(&mut parent, child, Some("work".into()));
    wait_until("helper did not open a job", || {
        helper.inspect(|view| view.mail().job()).unwrap().is_some()
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(helper.is_live(), "idle must not bound working time");
    assert_eq!(parent.body.nursery.dismiss_all(), Vec::<String>::new());
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Failed(_))
    ));
}

#[test]
fn helper_ends_after_resting_and_does_not_repeat_its_report() {
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = Duration::from_millis(50);
    let mut parent = Agent::for_test_with(launch).unwrap();
    let mut child = parent.fresh_child_named("helper").unwrap();
    set_provider(
        &mut child,
        scripted("test-model", Script::new().then(reply("42"))),
    );
    let id = child.id();
    let helper = launch_child(&mut parent, child, Some("work".into()));
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Replied(FOValue::Int { value: 42 }))
    ));
    wait_until("resting helper did not time out", || !helper.is_live());
    assert_eq!(next_join(&mut parent), id);
    join(&mut parent.body, id);
    assert!(!parent.body.nursery.holds(id));
    assert!(parent.mailbox.drain().front().is_none());
}

#[test]
fn a_previous_reply_does_not_suppress_followup_repairs() {
    for repair in [
        Reply::text("prose without a return"),
        Reply::empty(),
        Reply::stopped("early-stop"),
        Reply::truncated_with_tool_calls(vec![]),
        Reply::stalled("partial response"),
    ] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child_named("helper").unwrap();
        set_provider(
            &mut child,
            scripted("test-model", Script::new().then(reply("1"))),
        );
        let first = task_exchange(&mut child, "first task");
        settle(&mut child, first);
        assert!(matches!(
            next_child(&mut parent),
            (_, ChildStatus::Replied(FOValue::Int { value: 1 }))
        ));
        set_provider(
            &mut child,
            scripted("test-model", Script::new().then(repair).then(reply("2"))),
        );
        child
            .address()
            .message(parent.address(), "second task".into())
            .unwrap();
        let exchange = child.take_exchange().expect("follow-up");
        let outcome = child.exchange(&exchange);
        assert!(matches!(outcome, AgentOutcome::Replied));
        settle(&mut child, outcome);
        assert!(matches!(
            next_child(&mut parent),
            (_, ChildStatus::Replied(FOValue::Int { value: 2 }))
        ));
        assert!(!child.address().inspect(View::working).unwrap());
        assert!(child.is_ready());
    }
}

#[test]
fn nonreply_followups_publish_new_failure_instead_of_the_previous_reply() {
    for failure in [
        (0..4).fold(Script::new(), |script, _| {
            script.then(Reply::text("no reply"))
        }),
        (0..4).fold(Script::new(), |script, _| {
            script.then(Reply::stopped("early-stop"))
        }),
        Script::new().then(Reply::error(ProviderError::Api {
            model: "test-model".into(),
            cause: crate::agent::testkit::service_response(400, "terminal failure"),
        })),
        Script::new().then(Reply::panicking()),
    ] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child_named("helper").unwrap();
        set_provider(
            &mut child,
            scripted("test-model", Script::new().then(reply("1"))),
        );
        let first = task_exchange(&mut child, "first task");
        settle(&mut child, first);
        let _report = next_child(&mut parent);
        set_provider(&mut child, scripted("test-model", failure));
        child
            .address()
            .message(parent.address(), "follow up".into())
            .unwrap();
        let exchange = child.take_exchange().expect("follow-up");
        let outcome = child.exchange(&exchange);
        let reason = outcome.clone().reason();
        settle(&mut child, outcome);
        let (_, status) = next_child(&mut parent);
        assert!(matches!(status, ChildStatus::Failed(ref failure) if failure == &reason));
        assert!(
            child.address().inspect(|view| matches!(view.report(), Some(ChildStatus::Failed(failure)) if failure == &reason)).unwrap()
        );
        assert!(!child.address().inspect(View::working).unwrap());
        assert!(child.is_ready());
    }
}

#[test]
fn status_records_publish_reports_without_a_working_compatibility_record() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    let log = child.log_dir().path().join(RECORD);
    assert!(child.address().inspect(View::working).unwrap());
    child.report(ChildStatus::Replied(FOValue::Int { value: 1 }));
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Replied(FOValue::Int { value: 1 }))
    ));
    child
        .address()
        .message(parent.address(), "follow up".into())
        .unwrap();
    assert!(child.address().inspect(View::working).unwrap());
    assert!(
        child
            .address()
            .inspect(|view| {
                view.report() == Some(&ChildStatus::Replied(FOValue::Int { value: 1 }))
            })
            .unwrap()
    );
    let _teardown = child.teardown();
    let (_, status) = next_child(&mut parent);
    assert!(
        matches!(status, ChildStatus::Failed(ref why) if why == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))
    );
    assert!(
        child.address().inspect(|view| matches!(view.report(), Some(ChildStatus::Failed(why)) if why == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))).unwrap()
    );
    drop(child);
    let records = read_records(&log).unwrap();
    let reports: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Control(crate::record::Control::Status { status }) => Some(status),
            _ => None,
        })
        .collect();
    assert_eq!(reports.len(), 2);
    assert!(
        matches!(reports[1], ChildStatus::Failed(why) if why == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))
    );
    let last_report = records
        .iter()
        .rposition(|record| {
            matches!(
                record,
                Record::Control(crate::record::Control::Status { .. })
            )
        })
        .unwrap();
    let ended = records
        .iter()
        .position(|record| matches!(record, Record::Forensic(Forensic::SessionEnded)))
        .unwrap();
    assert!(last_report < ended);
}

#[test]
fn a_followup_crossing_a_reply_keeps_the_parent_pending_and_the_report_unread() {
    let mut parent = trunk(false);
    let child = parent.fresh_child_named("helper").unwrap();
    let helper = child.address().clone();
    let (release, ready) = std::sync::mpsc::channel();
    parent.body.nursery.adopt(
        helper.clone(),
        Joined::new(std::thread::spawn(move || {
            ready.recv_timeout(Duration::from_secs(10)).unwrap();
            let mut child = child;
            child.teardown()
        })),
    );
    let _exchange = open_job(&mut parent);
    let job = parent
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    helper
        .message(parent.address(), "follow up".into())
        .unwrap();
    helper
        .deliver_report(ChildStatus::Replied(FOValue::Unit))
        .unwrap();
    assert!(
        helper.inspect(View::owes).unwrap(),
        "queued parent input is still owed"
    );
    assert!(parent.owing());
    let _report = parent.take_exchange().expect("report, not settlement");
    assert_eq!(
        parent.address().inspect(|view| view.mail().job()).unwrap(),
        Some(job)
    );
    release.send(()).unwrap();
    let failures = parent.body.nursery.join(helper.id());
    assert_eq!(failures, Vec::<String>::new());
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Failed(_))
    ));
    assert!(parent.address().is_live());
}

#[test]
fn a_parent_waking_after_a_report_cannot_settle_without_reading_it() {
    for kind in [false, true] {
        let mut parent = trunk(kind);
        let mut helper = test_agent(
            &parent.fleet,
            TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
        )
        .unwrap();
        let handle = (*helper).clone();
        take_task(&mut helper.mailbox);
        parent.body.nursery.adopt(
            handle.clone(),
            Joined::new(std::thread::spawn(move || {
                wait_until("helper ended", || !helper.is_live());
                drop(helper);
                Teardown { failures: vec![] }
            })),
        );
        let parent_handle = parent.address().clone();
        let _timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || {
            parent_handle.end_life();
        });
        parent.address().steer("work".into(), None).unwrap();
        let exchange = parent.take_exchange().expect("human input");
        assert_eq!(parent.address().inspect(View::owes).unwrap(), kind);
        handle
            .deliver_report(ChildStatus::Replied(FOValue::Unit))
            .unwrap();
        assert!(
            !parent.owing(),
            "report is already queued when the debt clears"
        );
        assert!(!handle.inspect(View::owes).unwrap());
        assert!(parent.mailbox.has_input());
        set_provider(
            &mut parent,
            scripted(
                "test-model",
                Script::new().then(Reply::text("read the report next")),
            ),
        );
        let feed = crate::agent::testkit::observe(&parent);
        let rx = feed.rx();
        let _outcome = parent.exchange(&exchange);
        let records = crate::bus::drain_records(rx);
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
                .count(),
            1
        );
        assert!(
            !records
                .iter()
                .any(|record| matches!(record, Record::Forensic(Forensic::Nudge { .. })))
        );
        assert!(parent.mailbox.has_input());
        let _report = parent.take_exchange().expect("report before settlement");
        assert!(matches!(
            parent.mailbox.next(parent.owing()),
            Next::Settled { stopped: false, .. }
        ));
    }
}

#[test]
fn human_work_on_a_resting_helper_is_quiet_under_every_parent_admission() {
    for admission in [
        Admission::Free,
        Admission::Gated,
        Admission::Parent {
            idle: Duration::from_hours(5),
        },
    ] {
        let mut launch = TestLaunch::new("system");
        launch.policy.returns = false;
        launch.policy.admission = admission;
        let mut parent = Agent::for_test_with(launch).unwrap();
        let mut child = parent.fresh_child_named("helper").unwrap();
        take_task(&mut child.mailbox);
        parent.body.nursery.adopt(
            child.address().clone(),
            Joined::new(std::thread::spawn(|| Teardown { failures: vec![] })),
        );
        assert!(parent.owing());
        child.report(ChildStatus::Replied(FOValue::Int { value: 1 }));
        assert!(!parent.owing());
        let _report = next_child(&mut parent);
        let feed = observe(&parent);
        attach(&child);
        let take_commits = || {
            feed.rx()
                .drain_pending()
                .into_iter()
                .filter_map(|signal| match signal {
                    Signal::Commit(id, commit) => Some((id, commit)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let child_handle = child.address().clone();
        let _timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || {
            child_handle.end_life();
        });
        child.address().steer("human task".into(), None).unwrap();
        let exchange = child.take_exchange().expect("human input");
        assert!(child.address().inspect(View::working).unwrap());
        assert!(!child.address().inspect(View::owes).unwrap());
        assert!(parent.mailbox.drain().front().is_none());
        assert!(
            parent
                .address()
                .inspect(|view| view.mail().job())
                .unwrap()
                .is_none()
        );
        set_provider(
            &mut child,
            scripted("test-model", Script::new().then(reply("2"))),
        );
        let outcome = child.exchange(&exchange);
        settle(&mut child, outcome);
        assert!(
            child
                .address()
                .inspect(|view| {
                    view.report() == Some(&ChildStatus::Replied(FOValue::Int { value: 2 }))
                })
                .unwrap()
        );
        assert!(!child.address().inspect(View::working).unwrap());
        assert!(parent.mailbox.drain().front().is_none());
        assert!(parent.rendered_messages().is_empty());
        assert!(
            !take_commits()
                .into_iter()
                .any(|(id, commit)| id == parent.id()
                    && commit.records().iter().any(|record| matches!(
                        record.value(),
                        Record::Control(crate::record::Control::JobOpened)
                            | Record::Display(Display::SubagentDone { .. })
                    ))),
            "the parent's recorder receives nothing about human-only work"
        );
        assert!(!child.address().inspect(View::owes).unwrap());
        assert!(!parent.owing());
        child.address().steer("human note".into(), None).unwrap();
        assert!(!child.address().inspect(View::owes).unwrap());
        assert!(!parent.owing());
        let exchange = child.take_exchange().expect("second human input");
        assert!(!child.address().inspect(View::owes).unwrap());
        assert!(!parent.owing());
        set_provider(
            &mut child,
            scripted("test-model", Script::new().then(Reply::text("noted"))),
        );
        let outcome = child.exchange(&exchange);
        assert!(!child.address().inspect(View::owes).unwrap());
        assert!(!parent.owing());
        settle(&mut child, outcome);
        assert!(!child.address().inspect(View::owes).unwrap());
        assert!(!parent.owing());
        let commits = take_commits();
        let records: Vec<_> = commits
            .iter()
            .filter(|(id, _)| *id == child.id())
            .flat_map(|(_, commit)| commit.records().iter().map(crate::record::Recorded::value))
            .collect();
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
                .count(),
            1
        );
        assert!(!records.iter().any(|record| matches!(
            record,
            Record::Forensic(Forensic::Nudge { .. })
                | Record::Control(crate::record::Control::Status { .. })
        )));
        assert!(
            child
                .address()
                .inspect(|view| {
                    view.report() == Some(&ChildStatus::Replied(FOValue::Int { value: 2 }))
                })
                .unwrap()
        );
        assert!(!child.address().inspect(View::working).unwrap());
        assert!(!parent.mailbox.has_input());
        assert!(parent.mailbox.drain().front().is_none());
        assert!(
            parent
                .address()
                .inspect(|view| view.mail().job())
                .unwrap()
                .is_none()
        );
        assert!(parent.rendered_messages().is_empty());
        assert!(commits.iter().all(|(id, _)| *id != parent.id()));
    }
}

#[test]
fn stop_recalls_human_text_but_helpers_wake_the_same_parent_job() {
    let mut parent = trunk(false);
    let mut helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let handle = (*helper).clone();
    take_task(&mut helper.mailbox);
    parent.body.nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            wait_until("parent teardown ends helper", || !helper.is_live());
            drop(helper);
            Teardown { failures: vec![] }
        })),
    );
    parent.address().steer("work".into(), None).unwrap();
    let exchange = parent.take_exchange().expect("work");
    let job = parent
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    parent.address().steer("queued one".into(), None).unwrap();
    parent.address().steer("queued two".into(), None).unwrap();
    assert_eq!(
        parent.address().stop(job).unwrap(),
        Some(vec!["queued one\nqueued two".into()])
    );
    assert!(exchange.is_cancelled());
    assert!(handle.is_live());
    assert!(handle.inspect(View::owes).unwrap());
    handle
        .deliver_report(ChildStatus::Replied(FOValue::Int { value: 42 }))
        .unwrap();
    let resumed = parent.take_exchange().expect("helper wakes parent");
    assert_eq!(
        parent.address().inspect(|view| view.mail().job()).unwrap(),
        Some(job)
    );
    assert!(!resumed.is_cancelled());
    set_provider(
        &mut parent,
        scripted(
            "test-model",
            Script::new().then(Reply::text("read helper report")),
        ),
    );
    let outcome = parent.exchange(&resumed);
    assert!(matches!(outcome, AgentOutcome::Failed(_)));
    assert!(
        serde_json::to_string(&parent.rendered_messages())
            .unwrap()
            .contains("helper")
    );
    assert!(matches!(
        parent.mailbox.next(parent.owing()),
        Next::Settled { stopped: true, .. }
    ));
}

#[test]
fn a_stopped_helper_reports_stopped_even_after_a_later_exchange_runs() {
    for followup in [false, true] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child_named("helper").unwrap();
        child
            .address()
            .post(Input::Task(crate::bus::AgentMessage {
                from: parent.id(),
                from_name: parent.address().name().to_owned(),
                text: "first".into(),
            }))
            .unwrap();
        let exchange = child.take_exchange().expect("first input");
        let job = child
            .address()
            .inspect(|view| view.mail().job())
            .unwrap()
            .unwrap();
        if followup {
            child
                .address()
                .message(parent.address(), "queued follow-up".into())
                .unwrap();
        }
        assert_eq!(child.address().stop(job).unwrap(), Some(vec![]));
        assert!(exchange.is_cancelled());
        let outcome = if followup {
            set_provider(
                &mut child,
                scripted(
                    "test-model",
                    Script::new().then(Reply::error(ProviderError::Api {
                        model: "test-model".into(),
                        cause: crate::agent::testkit::service_response(400, "no reply"),
                    })),
                ),
            );
            let exchange = child
                .take_exchange()
                .expect("Stop preserves the queued parent message");
            assert!(!exchange.is_cancelled());
            child.exchange(&exchange)
        } else {
            AgentOutcome::Cancelled
        };
        settle(&mut child, outcome);
        assert!(matches!(next_child(&mut parent), (_, ChildStatus::Stopped)));
        assert!(
            child
                .address()
                .inspect(|view| view.report() == Some(&ChildStatus::Stopped))
                .unwrap()
        );
    }
}

#[test]
fn ending_a_parent_joins_helper_engines_before_ending_its_own() {
    let mut parent = trunk(false);
    let child = parent.fresh_child_named("helper").unwrap();
    let helper = child.address().clone();
    let parent_engine = Arc::clone(parent.engine().identity());
    let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ended = observed.clone();
    parent.body.nursery.adopt(
        helper.clone(),
        Joined::new(std::thread::spawn(move || {
            wait_until("parent life did not end helper", || {
                !child.address().is_live()
            });
            let mut child = child;
            let teardown = child.teardown();
            assert!(
                parent_engine.session_ended().unwrap().is_none(),
                "parent engine must outlive the helper's teardown"
            );
            ended.store(true, std::sync::atomic::Ordering::Release);
            teardown
        })),
    );
    let engine = Arc::clone(parent.engine().identity());
    let teardown = parent.teardown();
    assert_eq!(teardown.failures, Vec::<String>::new());
    assert!(observed.load(std::sync::atomic::Ordering::Acquire));
    assert!(!helper.is_live());
    assert!(engine.session_ended().unwrap().is_some());
    assert!(!parent.body.nursery.holds(helper.id()));
}

#[test]
fn joining_a_helper_collects_failures_without_recording_them_again_in_the_parent() {
    let mut parent = trunk(false);
    let helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let id = helper.id();
    parent.body.nursery.adopt(
        (*helper).clone(),
        Joined::new(std::thread::spawn(move || {
            drop(helper);
            Teardown {
                failures: vec!["helper's certified failure".into()],
            }
        })),
    );
    join(&mut parent.body, id);
    assert!(!parent.body.nursery.holds(id));
    assert_eq!(parent.body.failures, vec!["helper's certified failure"]);
    assert!(
        parent
            .prompt_for_input(&Input::Child {
                id,
                name: Arc::from("helper"),
                status: ChildStatus::Stopped,
                elapsed: Duration::ZERO
            })
            .is_none()
    );
    let teardown = parent.teardown();
    assert_eq!(teardown.failures, vec!["helper's certified failure"]);
    assert!(
        !read_records(&parent.log_dir().path().join(RECORD))
            .unwrap()
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::TeardownFailed { .. })))
    );
}

#[test]
fn an_uncertified_helper_end_is_recorded_once_and_travels_in_parent_teardown() {
    let worker = HeldWorker::new("test-uncertified-helper-worker");
    let _release = worker.release_on_drop();
    let builtins = worker.builtins();
    let mut parent = Agent::for_test_with(TestLaunch {
        definitions: dressed(move |runtime| runtime.install_captured_builtins(&builtins)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    dress_next_shell(|shell| shell.set_worker_drain_grace(Duration::from_millis(20)));
    let mut child = parent.fresh_child_named("helper").unwrap();
    let log = child.log_dir().path().join(RECORD);
    let result = child.ral(
        &SessionScope::default().child(),
        "let h = spawn \"held\" { test-uncertified-helper-worker }",
        5,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&child);
    assert_eq!(entries.len(), 1);
    worker.wait_entered();
    let helper = launch_child(&mut parent, child, None);
    let teardown = parent.teardown();
    assert_eq!(teardown.failures.len(), 1);
    assert!(teardown.failures[0].contains("ended without certified engine teardown"));
    assert!(!helper.is_live());
    let records = read_records(&log).unwrap();
    let failures: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Forensic(Forensic::TeardownFailed { failure }) => Some(failure),
            _ => None,
        })
        .collect();
    assert_eq!(failures, vec![&teardown.failures[0]]);
    assert!(
        !read_records(&parent.log_dir().path().join(RECORD))
            .unwrap()
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::TeardownFailed { .. })))
    );
    worker.release();
    wait_until("held worker did not finish after release", || {
        entries
            .iter()
            .all(|entry| entry.handle.sample().has_ended())
    });
}

#[test]
fn a_job_settles_when_an_ended_helper_has_no_debt() {
    let mut parent = trunk(false);
    let home = SessionScope::default().child();
    let mut helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), home.clone()),
    )
    .unwrap();
    let handle = (*helper).clone();
    take_task(&mut helper.mailbox);
    let (release, receiver) = std::sync::mpsc::channel();
    parent.body.nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            receiver.recv_timeout(Duration::from_secs(10)).unwrap();
            drop(helper);
            Teardown { failures: vec![] }
        })),
    );
    let _exchange = open_job(&mut parent);
    handle
        .deliver_report(ChildStatus::Replied(FOValue::Unit))
        .unwrap();
    let _report = next_child(&mut parent);
    home.cancel(CancelCause::Cancelled);
    assert!(!parent.owing());
    let parent_handle = parent.address().clone();
    let _timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || {
        parent_handle.end_life();
    });
    assert!(matches!(
        parent.mailbox.next(parent.owing()),
        Next::Settled { stopped: false, .. }
    ));
    release.send(()).unwrap();
    join(&mut parent.body, handle.id());
    assert!(!parent.body.nursery.holds(handle.id()));
}

#[test]
fn read_uses_a_helpers_published_status_even_before_its_report_is_taken_up() {
    let mut parent = trunk(false);
    let mut helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let handle = (*helper).clone();
    take_task(&mut helper.mailbox);
    parent.body.nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            wait_until("parent must end the helper", || !helper.is_live());
            drop(helper);
            Teardown { failures: vec![] }
        })),
    );
    let working = parent.ral(
        &SessionScope::default().child(),
        "exarch-agents `read 'helper'",
        5,
    );
    assert!(working.failed);
    assert!(working.text.contains("working"), "{}", working.text);
    handle
        .deliver_report(ChildStatus::Replied(FOValue::String {
            value: "published answer".into(),
        }))
        .unwrap();
    let answer = parent.ral(
        &SessionScope::default().child(),
        "exarch-agents `read 'helper'",
        5,
    );
    assert!(!answer.failed, "{}", answer.text);
    assert!(answer.text.contains("published answer"), "{}", answer.text);
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Replied(_))
    ));
}

#[test]
fn clear_joins_a_retiring_helper_before_discarding_its_notification() {
    let mut parent = trunk(false);
    let helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let handle = (*helper).clone();
    let joined = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = joined.clone();
    let (release, waiting) = std::sync::mpsc::channel();
    parent.body.nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            waiting.recv_timeout(Duration::from_secs(10)).unwrap();
            drop(helper);
            seen.store(true, std::sync::atomic::Ordering::Release);
            Teardown { failures: vec![] }
        })),
    );
    handle.end_life();
    release.send(()).unwrap();
    parent.clear().unwrap();
    assert!(
        joined.load(std::sync::atomic::Ordering::Acquire),
        "clear returned before the retiring helper's thread finished"
    );
    assert!(parent.mailbox.drain().front().is_none());
}

#[test]
fn a_helper_writer_failure_at_teardown_failed_reaches_died_and_parent() {
    let worker = HeldWorker::new("test-uncertified-writer-worker");
    let _release = worker.release_on_drop();
    let builtins = worker.builtins();
    let mut parent = Agent::for_test_with(TestLaunch {
        definitions: dressed(move |runtime| runtime.install_captured_builtins(&builtins)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    dress_next_shell(|shell| shell.set_worker_drain_grace(Duration::from_millis(20)));
    let mut child = parent.fresh_child_named("helper").unwrap();
    let feed = parent.fleet.take_feed().expect("an unclaimed feed");
    let rx = feed.rx();
    let result = child.ral(
        &SessionScope::default().child(),
        "let h = spawn \"held\" { test-uncertified-writer-worker }",
        5,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&child);
    assert_eq!(entries.len(), 1);
    worker.wait_entered();
    child.report(ChildStatus::Replied(FOValue::Unit));
    child.seam().fail_after(0);
    let helper = launch_child(&mut parent, child, None);
    let failures = parent.teardown().failures;
    assert_eq!(failures.len(), 2);
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("ended without certified engine teardown"))
    );
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("injected record write failure"))
    );
    assert!(rx.drain_pending().iter().any(|signal| matches!(signal,
        Signal::Transient(id, Transient::Died { failures: reported }) if *id == helper.id() && *reported == failures
    )));
    worker.release();
    wait_until("held worker did not finish after release", || {
        entries
            .iter()
            .all(|entry| entry.handle.sample().has_ended())
    });
}

#[test]
fn a_parent_messaging_at_the_idle_deadline_gets_a_report_or_a_refusal_never_silence() {
    let idle = Duration::from_millis(25);
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = idle;
    let mut parent = Agent::for_test_with(launch).unwrap();
    let mut child = parent.fresh_child_named("helper").unwrap();
    set_provider(
        &mut child,
        scripted(
            "test-model",
            (0..200).fold(Script::new(), |script, _| script.then(reply("1"))),
        ),
    );
    let helper = launch_child(&mut parent, child, Some("work".into()));
    assert!(matches!(
        next_child(&mut parent),
        (_, ChildStatus::Replied(_))
    ));
    let mut accepted = 0;
    while helper.message(parent.address(), "again".into()).is_ok() {
        accepted += 1;
        assert!(accepted < 200, "the helper never timed out");
        assert!(
            matches!(next_child(&mut parent), (_, ChildStatus::Replied(_))),
            "an accepted message owes a report"
        );
        std::thread::sleep(idle);
    }
    assert!(matches!(
        helper.message(parent.address(), "late".into()),
        Err(Refused::Ended)
    ));
    assert_eq!(next_join(&mut parent), helper.id());
    assert!(parent.fleet.registry.resolve("helper").is_none());
}

#[test]
fn dropping_an_unrun_parent_joins_its_working_helper_before_ending_its_engine() {
    let root = Agent::for_test_with(TestLaunch {
        definitions: dressed(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    let mut parent = marshalled_child(&root, "parent", "`inherit");
    let mut grandchild = marshalled_child(&parent, "grandchild", "`inherit");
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
    let grand_engine = Arc::clone(grandchild.engine().identity());
    let grandchild = launch_child(&mut parent, grandchild, Some("work".into()));
    wait_until("grandchild did not start work", || {
        grandchild
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_some()
    });
    let engine = Arc::clone(parent.engine().identity());
    let order = {
        let (engine, grand_engine) = (engine.clone(), grand_engine.clone());
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let parent_ended = engine.session_ended().unwrap().is_some();
                let grandchild_ended = grand_engine.session_ended().unwrap().is_some();
                if parent_ended {
                    return grandchild_ended;
                }
                assert!(Instant::now() < deadline, "the parent never ended");
                std::thread::yield_now();
            }
        })
    };
    drop(parent);
    assert!(!grandchild.is_live());
    assert!(root.fleet.registry.resolve("grandchild").is_none());
    assert!(grand_engine.session_ended().unwrap().is_some());
    assert!(engine.session_ended().unwrap().is_some());
    assert!(
        order.join().unwrap(),
        "the parent's engine ended before its helper's"
    );
}

#[test]
fn an_unread_human_post_makes_a_returning_roots_teardown_report_failed_once() {
    let mut root = trunk(true);
    let handle = root.address();
    handle.steer("never admitted".into(), None).unwrap();
    assert!(handle.inspect(|view| view.mail().job()).unwrap().is_none());
    assert!(handle.inspect(View::owes).unwrap());
    let pending = handle.queued_posts();
    let home = root.mailbox.home();
    handle.after_report_commit(move || assert!(home.is_cancelled()));
    assert_eq!(root.teardown().failures, [] as [String; 0]);
    let handle = root.address();
    assert!(
        handle
            .inspect(|view| view.report()
                == Some(&ChildStatus::Failed(crate::record::ChildFailure::Cause(
                    crate::failure::HelperFailure::EndedBeforeReporting
                ))))
            .unwrap()
    );
    assert!(!handle.inspect(View::owes).unwrap());
    assert_eq!(handle.queued_posts(), [] as [crate::record::PostId; 0]);
    let reader = root.seam().reader();
    let _run_owner = root.fleet.clone();
    drop(root);
    let commits: Vec<_> = reader.since(None).unwrap().2.map(Result::unwrap).collect();
    let reports: Vec<_> = commits
        .iter()
        .filter(|commit| {
            commit.records().iter().any(|record| {
                matches!(
                    record.value(),
                    Record::Control(crate::record::Control::Status { .. })
                )
            })
        })
        .collect();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].records().iter().any(|record| matches!(record.value(), Record::Control(crate::record::Control::Withdrawn { posts }) if posts.iter().copied().collect::<Vec<_>>() == pending)));
}

#[test]
fn human_posts_coalesce_across_a_pending_helper_join() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child.report(ChildStatus::Replied(FOValue::Unit));
    let _initial_report = next_child(&mut parent);
    parent
        .address()
        .steer("first fragment".into(), None)
        .unwrap();
    child.address().end_life();
    let helper = launch_child(&mut parent, child, None);
    wait_until("helper did not depart", || {
        parent.fleet.registry.resolve("helper").is_none()
    });
    wait_until("join was not queued", || {
        parent
            .mailbox
            .address()
            .source_depths()
            .iter()
            .any(|(source, depth)| *source == Source::Agent && *depth == 1)
    });
    parent
        .address()
        .steer("second fragment".into(), None)
        .unwrap();
    assert_eq!(
        parent.address().queued(),
        ["first fragment\nsecond fragment"]
    );
    let exchange = parent.take_exchange().expect("coalesced human prompt");
    assert_eq!(
        parent
            .rendered_messages()
            .last()
            .and_then(|message| message.content.first_text()),
        Some("first fragment\nsecond fragment")
    );
    assert!(parent.body.nursery.holds(helper.id()));
    set_provider(
        &mut parent,
        scripted("test-model", Script::new().then(Reply::text("one answer"))),
    );
    let outcome = parent.exchange(&exchange);
    let records = read_records(&parent.log_dir().path().join(RECORD)).unwrap();
    let prompts: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(
                Transcript::UserPrompt {
                    text,
                    voice: Voice::Human,
                    ..
                }
                | Transcript::Steering {
                    text,
                    voice: Voice::Human,
                    ..
                },
            ) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(prompts, ["first fragment\nsecond fragment"]);
    assert_eq!(next_join(&mut parent), helper.id());
    join(&mut parent.body, helper.id());
    assert!(!parent.body.nursery.holds(helper.id()));
    assert_eq!(parent.body.failures, [] as [String; 0]);
    settle(&mut parent, outcome);
}

#[test]
fn a_dead_helpers_unread_parent_post_is_paid_before_the_parents_reply_reminder_with_join_pending() {
    let mut parent = trunk(true);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child.report(ChildStatus::Replied(FOValue::Unit));
    let _initial_report = next_child(&mut parent);
    // Establish the returning parent's human debt without invoking the provider yet.
    parent.address().steer("work".into(), None).unwrap();
    let _work = parent.take_exchange().expect("human input");
    child
        .address()
        .message(parent.address(), "unread follow-up".into())
        .unwrap();
    let pending = child.address().queued_posts();
    let journal = child.seam().reader();
    child.address().end_life();
    let feed = crate::agent::testkit::observe(&parent);
    let rx = feed.rx();
    let helper = launch_child(&mut parent, child, None);
    wait_until("failure notice and join were not queued", || {
        parent
            .mailbox
            .address()
            .source_depths()
            .iter()
            .any(|(source, depth)| *source == Source::Agent && *depth == 2)
    });
    assert!(!helper.inspect(View::owes).unwrap());
    assert!(!parent.owing());
    let records = read_records(&helper.log_dir().path().join(RECORD)).unwrap();
    let commits: Vec<_> = journal.since(None).unwrap().2.map(Result::unwrap).collect();
    let failure_commit = commits.iter().find(|commit| commit.records().iter().any(|record| matches!(record.value(), Record::Control(crate::record::Control::Status { status: ChildStatus::Failed(reason) }) if reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting)))).unwrap();
    assert!(failure_commit.records().iter().any(|record| matches!(record.value(), Record::Control(crate::record::Control::Withdrawn { posts }) if posts.iter().copied().collect::<Vec<_>>() == pending)));
    assert_eq!(records.iter().filter(|record| matches!(record, Record::Control(crate::record::Control::Status { status: ChildStatus::Failed(reason) }) if reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))).count(), 1);
    assert!(records.iter().any(|record| matches!(record, Record::Control(crate::record::Control::Withdrawn { posts }) if posts.iter().copied().collect::<Vec<_>>() == pending)));
    let exchange = {
        let Next::Take { mut hand, exchange } = parent.mailbox.next(parent.owing()) else {
            panic!("failure before join")
        };
        let Some(Unit::Input(inputs)) = hand.front() else {
            panic!("expected a lent failure report")
        };
        assert!(matches!(
            &inputs.first.1,
            Input::Child {
                status: ChildStatus::Failed(crate::record::ChildFailure::Cause(
                    crate::failure::HelperFailure::EndedBeforeReporting
                )),
                ..
            }
        ));
        assert!(take_input(&mut hand, &mut parent.body, &parent.state).unwrap());
        exchange
    };
    set_provider(
        &mut parent,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::text("noted the failure"))
                .then(reply("'parent answer'")),
        ),
    );
    let outcome = parent.exchange(&exchange);
    assert!(matches!(outcome, AgentOutcome::Replied));
    assert!(records_for(rx, parent.id()).iter().any(|record| matches!(record,
        Record::Forensic(Forensic::Nudge { cause, .. }) if cause == "no-reply finish (returning agent)"
    )));
    assert!(parent.body.nursery.holds(helper.id()));
    assert_eq!(next_join(&mut parent), helper.id());
    join(&mut parent.body, helper.id());
    settle(&mut parent, outcome);
}
