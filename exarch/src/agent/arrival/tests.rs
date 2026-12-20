use super::*;
use crate::agent::Agent;
use crate::agent::testkit::{
    HeldWorker, WORKER_REGISTRY_TEST_BUILTINS, dressed_trunk, observe, take_job, workers,
};
use crate::bus::FleetBus;
use crate::card::testkit::card_value;
use crate::record::{ChildStatus, Commit, Control, JobId, Record, Settlement, Transcript};
use ral_core::carrier::Disconnect;
use ral_core::fact::WorkerState;
use ral_core::process::SessionScope;
use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
use ral_core::test_access::cancel_worker_for_cleanup;
use std::time::{Duration, Instant};

fn attach_sink(session: &Agent) -> FleetBus {
    let feed = observe(session);
    assert!(matches!(
        feed.rx().try_recv().unwrap(),
        crate::bus::Signal::Synced { .. }
    ));
    feed
}

fn surface(id: u64, title: &str) -> Input {
    Input::Surface {
        done: Some(DoneEvent {
            id: WorkerId(id),
            title: title.into(),
            elapsed_ms: 25,
            outcome: Done::Ok(()),
        }),
    }
}

fn take_line(session: &mut Agent, rx: &crate::bus::BusReceiver, accepted: bool) -> Commit {
    let before = session.seam().sync_count();
    assert_eq!(session.take_exchange().is_some(), accepted);
    assert_eq!(session.seam().sync_count(), before, "take-up does not sync");
    let crate::bus::Signal::Commit(_, commit) = rx.try_recv().unwrap() else {
        panic!("one take-up commit");
    };
    assert!(rx.try_recv().is_err(), "take-up emits only one line");
    commit
}

#[test]
fn a_child_report_is_taken_alone_or_with_its_display_and_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = attach_sink(&session);
    let rx = feed.rx();
    let helper = session.fresh_child_named("helper").unwrap();
    let reason = crate::record::ChildFailure::Cause(crate::failure::HelperFailure::NoReply);
    let report = || Input::Child {
        id: helper.id(),
        name: "helper".into(),
        status: ChildStatus::Failed(reason.clone()),
        elapsed: Duration::from_millis(1500),
    };
    let address = session.mailbox.address().clone();
    address.post(report()).unwrap();
    let declined = address.queued_posts();
    drop(rx.drain_pending());
    let take = take_line(&mut session, rx, false);
    assert!(matches!(take.values().as_slice(),
        [Record::Control(Control::Taken { posts })] if posts.iter().copied().eq(declined)
    ));
    assert!(
        session
            .address()
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_none()
    );
    session.body.nursery.adopt(
        helper.address().clone(),
        crate::agent::nursery::Joined::new(std::thread::spawn(|| {
            crate::agent::nursery::Teardown { failures: vec![] }
        })),
    );

    address.post(report()).unwrap();
    let accepted = address.queued_posts();
    drop(rx.drain_pending());
    let take = take_line(&mut session, rx, true);
    let records = take.values();
    assert!(
        matches!(records.as_slice(), [
        Record::Control(Control::JobOpened),
        Record::Control(Control::Taken { posts }),
        Record::Display(Display::SubagentDone { name, outcome, elapsed_ms: 1500 }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Harness, .. }),
    ] if posts.iter().copied().eq(accepted) && name == "helper"
        && *outcome == (Settlement::Failed { reason }) && text.contains("helper")),
        "{records:?}"
    );
}

#[test]
fn surface_batch_without_done_event_records_cards_and_wakes_model() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = attach_sink(&session);
    let rx = feed.rx();
    let (tail, done) = crate::shell_eval::surface::deferred(&[card_value(vec![])]);
    let recorder = session.seam();
    let before = recorder.sync_count();
    session
        .mailbox
        .address()
        .post_surface(session.generation(), done, tail);
    let crate::bus::Signal::Commit(_, delivery) = rx.try_recv().unwrap() else {
        panic!("one delivery line");
    };
    assert!(matches!(
        delivery.values().as_slice(),
        [
            Record::Control(Control::Posted(_)),
            Record::Display(Display::Card { .. }),
        ]
    ));
    assert_eq!(recorder.sync_count(), before, "delivery does not sync");
    let take = take_line(&mut session, rx, true);
    assert_eq!(take.number(), delivery.number() + 1);
    assert!(matches!(take.values().as_slice(), [
        Record::Control(Control::JobOpened),
        Record::Control(Control::Taken { posts }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Harness, .. }),
    ] if posts.iter().copied().eq([crate::record::PostId::of(&delivery)]) && text == "errand finished."));
}

#[test]
fn an_unclaimed_worker_completion_is_taken_with_its_display_and_prompt() {
    for job_already_open in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        if job_already_open {
            session
                .address()
                .post(Input::Wakeup {
                    booking: 1,
                    text: "start job".into(),
                })
                .unwrap();
            let _ = take_job(&mut session.mailbox, false).unwrap();
        }
        let prior_job = session.address().inspect(|view| view.mail().job()).unwrap();
        assert_eq!(prior_job.is_some(), job_already_open);
        let feed = attach_sink(&session);
        let rx = feed.rx();
        let run = session.ral(
            &SessionScope::default().child(),
            "let h = spawn \"finished\" { 7 }",
            10,
        );
        assert!(!run.failed, "{}", run.text);
        let posted = ral_core::test_helper::eventually(Duration::from_secs(10), || {
            session.address().queued_posts().first().copied()
        })
        .expect("the worker must post its completion");
        assert_eq!(session.address().queued_posts(), [posted]);
        let rows = session.engine().read(|t| t.workers()).unwrap();
        let [worker] = rows.as_slice() else {
            panic!("expected one worker, got {rows:?}");
        };
        assert_eq!(worker.state, WorkerState::Ready(Done::Ok(())));
        drop(rx.drain_pending());

        let take = take_line(&mut session, rx, true);
        let address = session.address();
        let records = take.values();
        let (job, tail) = match (prior_job, records.as_slice()) {
            (Some(job), tail) => (job, tail),
            (None, [Record::Control(Control::JobOpened), tail @ ..]) => {
                (JobId::from(take.number()), tail)
            }
            (None, _) => panic!("a completion opens a job at rest: {records:?}"),
        };
        assert_eq!(
            address.inspect(|view| view.mail().job()).unwrap(),
            Some(job)
        );
        assert!(
            matches!(tail, [
            Record::Control(Control::Taken { posts }),
            Record::Display(Display::Done { id: Some(id), title, elapsed_ms: Some(_), outcome: Done::Ok(()) }),
            Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Harness, preface: None, .. }),
        ] if posts.iter().copied().eq([posted]) && *id == worker.id && title == "finished"
            && text.contains("(finished)") && text.contains("`await $h`")),
            "{records:?}"
        );
        assert_eq!(address.queued_posts(), [] as [PostId; 0]);
    }
}

#[test]
fn a_claimed_worker_does_not_wake_the_model() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = attach_sink(&session);
    let rx = feed.rx();
    let run = session.ral(
        &SessionScope::default().child(),
        "let h = spawn \"claimed\" { 7 }\nawait $h",
        10,
    );
    assert!(!run.failed, "{}", run.text);
    let address = session.mailbox.address();
    let posted = ral_core::test_helper::eventually(Duration::from_secs(10), || {
        address.queued_posts().first().copied()
    })
    .expect("the claimed worker still posts its completion");
    drop(rx.drain_pending());
    let take = take_line(&mut session, rx, false);
    assert!(
        matches!(take.values().as_slice(), [Record::Control(Control::Taken { posts })]
        if posts.iter().copied().eq([posted]))
    );
    assert!(
        session
            .address()
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_absent_worker_completion_is_taken_without_a_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    decline_completion(&mut session, surface(1, "absent"));
}

fn decline_completion(session: &mut Agent, input: Input) {
    let Input::Surface { done } = input else {
        panic!("a worker completion");
    };
    let feed = attach_sink(session);
    let rx = feed.rx();
    let address = session.mailbox.address();
    address.post_surface(session.generation(), done, Vec::new());
    let posted = address.queued_posts();
    assert_eq!(posted.len(), 1);
    drop(rx.drain_pending());
    let take = take_line(session, rx, false);
    assert!(
        matches!(take.values().as_slice(), [Record::Control(Control::Taken { posts })]
        if posts.iter().copied().eq(posted))
    );
    assert!(
        session
            .address()
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_none()
    );
}

#[test]
fn stopping_suppresses_wakeup_while_ready_and_running_deliver() {
    let held = HeldWorker::new("test-arrival-hold");
    let builtins = held.builtins();
    let mut session = dressed_trunk(move |runtime| {
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
        runtime.install_captured_builtins(&builtins);
    });
    let _release = held.release_on_drop();
    session.ral(
        &SessionScope::default().child(),
        "let h_run = spawn \"running\" { test-clear-block-forever }\n\
         let h_stop = spawn \"stopping\" { test-arrival-hold }\n\
         let h_ready = spawn \"ready\" { 42 }",
        10,
    );
    held.wait_entered();
    session.ral(&SessionScope::default().child(), "cancel $h_stop", 10);

    let deadline = Instant::now() + Duration::from_secs(10);
    let (run_id, stop_id, ready_id) = loop {
        let rows = session.engine().read(|t| t.workers()).unwrap();
        let run = rows
            .iter()
            .find(|r| r.title == "running" && matches!(r.state, WorkerState::Running));
        let stop = rows
            .iter()
            .find(|r| r.title == "stopping" && matches!(r.state, WorkerState::Stopping));
        let ready = rows
            .iter()
            .find(|r| r.title == "ready" && matches!(r.state, WorkerState::Ready(_)));
        if let (Some(run), Some(stop), Some(ready)) = (run, stop, ready) {
            break (run.id, stop.id, ready.id);
        }
        assert!(
            Instant::now() < deadline,
            "workers did not reach expected states: {rows:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        session
            .prompt_for_input(&surface(stop_id, "stopping"))
            .is_none()
    );
    assert!(
        session
            .prompt_for_input(&surface(ready_id, "ready"))
            .is_some()
    );
    assert!(
        session
            .prompt_for_input(&surface(run_id, "running"))
            .is_some()
    );
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

#[test]
fn worker_probe_disconnect_declines_the_completion() {
    let mut session = Agent::for_test("system").unwrap();
    let cause = Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(
        ral_core::fact::ConnectionClosed::TransportDropped,
    ));
    session.engine().transport().disconnect(cause.clone());
    decline_completion(&mut session, surface(9, "unreadable"));
    assert_eq!(session.disconnect_cause(), Some(cause));
    assert!(session.address().is_live());
    assert_eq!(session.generation(), 0);
}

#[test]
fn stale_surface_generation_is_quiet_and_wakeups_render() {
    let session = Agent::for_test("system").unwrap();
    let feed = attach_sink(&session);
    let rx = feed.rx();
    let (tail, done) = crate::shell_eval::surface::deferred(&[card_value(vec![])]);
    session
        .mailbox
        .address()
        .post_surface(session.generation() + 1, done, tail);
    assert!(!session.mailbox.has_input());
    assert!(rx.drain_pending().is_empty());

    let prompt = session
        .prompt_for_input(&Input::Wakeup {
            booking: 2,
            text: "current wakeup".into(),
        })
        .unwrap();
    assert_eq!(prompt.text, "current wakeup");
    assert_eq!(prompt.voice, Voice::Wakeup);
    assert!(
        session
            .address()
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_none()
    );
}

#[test]
fn join_collects_failures_without_a_model_prompt() {
    use crate::agent::nursery::{Joined, Teardown};
    use crate::agent::testkit::{TestAgentSpec, take_task, test_agent};

    let mut session = Agent::for_test("system").unwrap();
    let mut helper = test_agent(
        &session.fleet,
        TestAgentSpec::child("helper", session.address(), session.mailbox.home().child()),
    )
    .unwrap();
    let handle = helper.clone();
    take_task(&mut helper.mailbox);
    let joined = Joined::new(std::thread::spawn(|| Teardown {
        failures: vec!["helper teardown".into()],
    }));
    session.body.nursery.adopt(handle, joined);
    helper.end_life();
    assert!(
        session.owing(),
        "taken task debt remains pending after the helper ends"
    );
    join(&mut session.body, helper.id());
    assert!(!session.body.nursery.holds(helper.id()));
    assert!(!session.owing());
    assert_eq!(session.body.failures, ["helper teardown"]);
    join(&mut session.body, helper.id());
    assert_eq!(
        session.body.failures.len(),
        1,
        "a failure is collected once"
    );
    assert!(
        session
            .prompt_for_input(&Input::Child {
                id: helper.id(),
                name: "helper".into(),
                status: ChildStatus::Stopped,
                elapsed: Duration::ZERO,
            })
            .is_none(),
        "joined helpers' late reports stay quiet"
    );
    session.body.failures.clear();
}
