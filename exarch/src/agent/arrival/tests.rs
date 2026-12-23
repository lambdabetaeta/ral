use super::*;
use crate::agent::testkit::{
    HeldWorker, WORKER_REGISTRY_TEST_BUILTINS, dressed_trunk, dropped, helper_of, observe,
    take_task, torn_down, waits, workers,
};
use crate::agent::{Agent, Prompt};
use crate::bus::{Extra, FleetBus};
use crate::card::testkit::card_value;
use crate::record::{Cause, Commit, Control, Record, Sender, Status, Transcript};
use ral_core::fact::WorkerState;
use ral_core::process::SessionScope;
use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
use ral_core::test_access::cancel_worker_for_cleanup;
use ral_core::test_helper::eventually;
use std::time::Duration;

fn attach_sink(session: &Agent) -> FleetBus {
    let feed = observe(session);
    assert!(matches!(
        feed.rx().try_recv().unwrap(),
        crate::bus::Signal::Born(..)
    ));
    feed
}

fn surface(id: u64, title: &str) -> DoneEvent {
    DoneEvent {
        id: WorkerId(id),
        title: title.into(),
        elapsed_ms: 25,
        outcome: Done::Ok(()),
    }
}

fn vetted(session: &Agent, done: DoneEvent) -> Option<Prompt> {
    session.prompt_for_input(&Sender::Surface, "", Some(&Extra::Done(done)))
}

fn take_line(session: &mut Agent, rx: &crate::bus::BusReceiver, accepted: bool) -> Commit {
    let before = session.seam().sync_count();
    assert_eq!(session.take_exchange().is_some(), accepted);
    assert_eq!(session.seam().sync_count(), before, "take-up does not sync");
    let crate::bus::Signal::Commit(commits) = rx.try_recv().unwrap() else {
        panic!("one take-up commit");
    };
    assert!(commits.rest.is_empty());
    assert!(rx.try_recv().is_err(), "take-up emits only one line");
    commits.first
}

#[test]
fn a_child_report_is_taken_alone_or_with_its_display_and_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = attach_sink(&session);
    let rx = feed.rx();
    let helper = session.fresh_child_named("helper").unwrap();
    let report = || {
        helper
            .address()
            .deliver_report(Status::Failed(Cause::NoReply))
            .unwrap();
    };
    let address = session.mailbox.address().clone();
    report();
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
    session.body.nursery.retain(helper.address().clone());
    report();
    let accepted = address.queued_posts();
    drop(rx.drain_pending());
    let take = take_line(&mut session, rx, true);
    let records = take.values();
    assert!(
        matches!(records.as_slice(), [
        Record::Control(Control::JobOpened),
        Record::Control(Control::Taken { posts }),
        Record::Display(Display::SubagentDone { name, outcome, .. }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Harness, .. }),
    ] if posts.iter().copied().eq(accepted) && name == "helper"
        && *outcome == Status::Failed(Cause::NoReply) && text.contains("helper")),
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
    let crate::bus::Signal::Commit(delivery) = rx.try_recv().unwrap() else {
        panic!("one delivery line");
    };
    assert!(delivery.rest.is_empty());
    let delivery = delivery.first;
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

fn spawned(session: &mut Agent, source: &str) -> PostId {
    let run = session.ral(&SessionScope::default().child(), source, 10);
    assert!(!run.failed, "{}", run.text);
    let posted = || session.address().queued_posts().first().copied();
    eventually(Duration::from_secs(10), posted).expect("the worker posts its completion")
}

fn at_rest(session: &Agent) -> bool {
    let job = session.address().inspect(|view| view.mail().job());
    job.unwrap().is_none()
}

/// The notice says how the worker ended and how to reach its value.
#[test]
fn an_unclaimed_worker_completion_is_taken_with_its_display_and_prompt() {
    for (source, says) in [
        ("let h = spawn \"title\" { 7 }", "(title)"),
        ("let h = spawn \"title\" { fail 'boom' }", "(failed): boom"),
    ] {
        let mut session = Agent::for_test("system").unwrap();
        let feed = attach_sink(&session);
        let posted = spawned(&mut session, source);
        drop(feed.rx().drain_pending());
        let take = take_line(&mut session, feed.rx(), true);
        let records = take.values();
        let [
            Record::Control(Control::JobOpened),
            Record::Control(Control::Taken { posts }),
            Record::Display(Display::Done { title, outcome, .. }),
            Record::Transcript(Transcript::UserPrompt {
                text,
                voice: Voice::Harness,
                ..
            }),
        ] = records.as_slice()
        else {
            panic!("a completion opens a job at rest: {records:?}");
        };
        assert!(posts.iter().copied().eq([posted]));
        assert_eq!(title, "title");
        assert_eq!(matches!(outcome, Done::Ok(())), !source.contains("fail"));
        for part in [says, "`await $h`"] {
            assert!(text.contains(part), "{text}");
        }
        assert!(
            !text.contains("!{worker"),
            "an ID recovers no handle: {text}"
        );
        assert_eq!(session.address().queued_posts(), [] as [PostId; 0]);
    }
}

#[test]
fn a_claimed_worker_does_not_wake_the_model() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = attach_sink(&session);
    let posted = spawned(&mut session, "let h = spawn \"claimed\" { 7 }\nawait $h");
    drop(feed.rx().drain_pending());
    let take = take_line(&mut session, feed.rx(), false);
    assert!(
        matches!(take.values().as_slice(), [Record::Control(Control::Taken { posts })]
        if posts.iter().copied().eq([posted]))
    );
    assert!(at_rest(&session));
}

/// A completion no worker row stands behind wakes nobody, and a lost engine
/// is left for the next request to replace.
#[test]
fn a_completion_without_its_worker_is_taken_without_a_prompt() {
    for lost in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        let feed = attach_sink(&session);
        if lost {
            session.engine().transport().disconnect(dropped());
        }
        let done = Some(surface(1, "absent"));
        session
            .address()
            .post_surface(session.generation(), done, vec![]);
        drop(feed.rx().drain_pending());
        let take = take_line(&mut session, feed.rx(), false);
        assert_eq!(take.values().len(), 1);
        assert!(at_rest(&session) && session.address().is_live());
        assert_eq!(session.disconnect_cause(), lost.then(dropped));
        assert_eq!(session.generation(), 0);
    }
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

    let states = || {
        let rows = session.engine().read(|t| t.workers()).unwrap();
        let id = |title: &str, reached: fn(&WorkerState) -> bool| {
            let row = |r: &&ral_core::fact::WorkerRow| r.title == title && reached(&r.state);
            rows.iter().find(row).map(|row| row.id)
        };
        Some((
            id("running", |state| matches!(state, WorkerState::Running))?,
            id("stopping", |state| matches!(state, WorkerState::Stopping))?,
            id("ready", |state| matches!(state, WorkerState::Ready(_)))?,
        ))
    };
    let reached = eventually(Duration::from_secs(10), states);
    let (run_id, stop_id, ready_id) = reached.expect("each worker reaches its state");
    assert!(vetted(&session, surface(stop_id, "stopping")).is_none());
    assert!(vetted(&session, surface(ready_id, "ready")).is_some());
    assert!(vetted(&session, surface(run_id, "running")).is_some());
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

#[test]
fn join_collects_failures_without_a_model_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    let mut helper = helper_of(&session.fleet, session.address(), "helper");
    take_task(&mut helper.mailbox);
    let joined = torn_down(&["helper teardown"]);
    session.body.nursery.adopt((*helper).clone(), joined);
    assert!(
        waits(session.address()),
        "the admitted task still owes an answer"
    );
    helper.close(Cause::Ended, None).unwrap();
    for _ in 0..2 {
        join(&mut session.body, helper.id());
        assert!(!waits(session.address()));
        assert_eq!(session.body.failures, ["helper teardown"], "collected once");
    }
    assert!(
        session.take_exchange().is_some(),
        "its report survives its join"
    );
    session.body.failures.clear();
}
