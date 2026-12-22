//! Runtime owners, their children, and the decision that precedes teardown.

use super::*;
use crate::agent::arrival::join;
use crate::agent::nursery::{Joined, Teardown};
use crate::bus::Extra;
use crate::record::Post;
use crate::record::{PostId, RECORD, Sender};
use ral_core::process::CancelCause;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const WAIT: Duration = Duration::from_secs(10);

fn poll_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "owner did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn next_child(parent: &mut Agent) -> (crate::record::AgentId, Status<FOValue>) {
    let registry = parent.fleet.registry.clone();
    let root = parent.id();
    let _deadline =
        ral_core::process::arm_callback(WAIT, move || registry.exit_root(root, Cause::Cancelled));
    let owing = parent.owing();
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = parent.mailbox.next(owing)
    else {
        panic!("a parent takes the report")
    };
    let (_, unit) = hand.take(Then::Nothing, Vec::new(), None).unwrap().unwrap();
    let (
        Post {
            sender: Sender::Report { child: id },
            ..
        },
        Some(Extra::Ended {
            outcome: status, ..
        }),
    ) = single_input(unit)
    else {
        panic!("a child report")
    };
    (id, status)
}

#[test]
fn an_open_helper_answers_a_follow_up_after_its_first_reply() {
    let mut parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    set_provider(
        &mut helper,
        scripted(
            "test-model",
            Script::new().then(reply("1")).then(reply("2")),
        ),
    );
    let handle = launch_child(&mut parent, helper, None);
    assert_eq!(
        next_child(&mut parent),
        (handle.id(), Status::Replied(FOValue::Int { value: 1 }))
    );
    fixture_message(parent.address(), &handle, "another question");
    assert_eq!(
        next_child(&mut parent),
        (handle.id(), Status::Replied(FOValue::Int { value: 2 }))
    );
    handle.close(Cause::Ended, None).unwrap();
    assert_eq!(
        parent.body.nursery.join(handle.id()),
        [] as [std::string::String; 0]
    );
}

#[test]
fn an_unread_parent_follow_up_remains_owed_after_the_current_reply() {
    let mut parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    let handle = helper.address();
    fixture_message(parent.address(), handle, "follow up");
    let pending = handle.queued_posts();
    handle
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    handle.inspect(|view| assert!(view.owes())).unwrap();
    assert_eq!(handle.queued_posts(), pending);
    assert!(
        matches!(drain_one(&mut parent.mailbox), (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Replied(FOValue::Unit), .. })) if child == helper.id())
    );
    close(&helper);
    assert!(
        matches!(drain_one(&mut parent.mailbox), (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Failed(Cause::Ended), .. })) if child == helper.id())
    );
}

#[test]
fn idle_expiry_follows_a_report_without_repeating_it() {
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = Duration::from_millis(50);
    let mut parent = Agent::for_test_with(launch).unwrap();
    let mut helper = parent.fresh_child_named("helper").unwrap();
    set_provider(
        &mut helper,
        scripted("test-model", Script::new().then(reply("42"))),
    );
    let handle = launch_child(&mut parent, helper, None);
    assert_eq!(
        next_child(&mut parent),
        (handle.id(), Status::Replied(FOValue::Int { value: 42 }))
    );
    poll_until(|| !handle.is_live());
    assert_eq!(
        parent.body.nursery.join(handle.id()),
        [] as [std::string::String; 0]
    );
    assert_eq!(parent.address().queued_posts(), []);
    let close = parent
        .fleet
        .log
        .closed_at(handle.id())
        .expect("idle expiry closed the helper");
    parent.fleet.log.certify(close).unwrap();
    assert_eq!(handle.home().cause(), Some(CancelCause::TimedOut));
}

#[test]
fn an_armed_booking_prevents_idle_expiry() {
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = Duration::from_millis(50);
    let mut parent = Agent::for_test_with(launch).unwrap();
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    helper.report(Status::Replied(FOValue::Unit));
    schedule(
        &mut helper,
        Trigger::After(Duration::from_secs(300)),
        "later".into(),
        "later".into(),
    );
    let handle = launch_child(&mut parent, helper, None);
    let _ = next_child(&mut parent);
    std::thread::sleep(Duration::from_millis(120));
    assert!(handle.is_live());
    handle.close(Cause::Ended, None).unwrap();
    assert_eq!(
        parent.body.nursery.join(handle.id()),
        [] as [std::string::String; 0]
    );
}

#[test]
fn a_root_cuts_and_joins_helper_engines_before_ending_its_own() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    let helper = child.address().clone();
    let parent_engine = Arc::clone(parent.engine().identity());
    let observed = Arc::new(AtomicBool::new(false));
    let ended = observed.clone();
    let engine = parent_engine.clone();
    parent.body.nursery.adopt(
        helper.clone(),
        Joined::new(std::thread::spawn(move || {
            poll_until(|| child.address().home().is_cancelled());
            let teardown = child.teardown();
            assert!(engine.session_ended().unwrap().is_none());
            ended.store(true, Ordering::Release);
            teardown
        })),
    );
    drop(parent);
    assert!(observed.load(Ordering::Acquire));
    assert!(!helper.is_live());
    assert!(parent_engine.session_ended().unwrap().is_some());
}

#[test]
fn clearing_an_owner_cancels_and_joins_the_previous_epoch() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    let helper = child.address().clone();
    let observed = Arc::new(AtomicBool::new(false));
    let ended = observed.clone();
    parent.body.nursery.adopt(
        helper.clone(),
        Joined::new(std::thread::spawn(move || {
            poll_until(|| child.address().home().is_cancelled());
            let teardown = child.teardown();
            ended.store(true, Ordering::Release);
            teardown
        })),
    );
    parent.clear().unwrap();
    assert!(observed.load(Ordering::Acquire));
    assert!(!parent.body.nursery.contains(helper.id()));
    assert_eq!(parent.generation(), 1);
    assert!(parent.address().is_live());
    assert!(parent.fleet.log.closed_at(helper.id()).is_some());
}

#[test]
fn a_post_close_engine_failure_is_unrecorded_but_reaches_died_and_the_join() {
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
    let feed = observe(&parent);
    let ran = child.ral(
        &SessionScope::default().child(),
        "let h = spawn \"held\" { test-uncertified-helper-worker }",
        5,
    );
    assert!(!ran.failed, "{}", ran.text);
    worker.wait_entered();
    let entries = workers(&child);
    close(&child);
    let prefix = parent.run_dir().read(RECORD).unwrap();
    let handle = launch_child(&mut parent, child, None);
    let failures = parent.body.nursery.join(handle.id());
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("ended without certified engine teardown"));
    assert_eq!(parent.run_dir().read(RECORD).unwrap(), prefix);
    let signals = feed.rx().drain_pending();
    assert!(signals.iter().any(|s| matches!(s, Signal::Transient(id, Transient::Died { reason: Cause::Ended, failures: reported }) if *id == handle.id() && *reported == failures)));
    assert!(!signals.iter().any(
        |s| matches!(s, Signal::Transient(id, Transient::Fault { .. }) if *id == handle.id())
    ));
    worker.release();
    poll_until(|| {
        entries
            .iter()
            .all(|entry| entry.handle.sample().has_ended())
    });
}

#[test]
fn reading_a_certified_status_does_not_consume_its_report() {
    let mut parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    let handle = helper.address().clone();
    take_task(&mut helper.mailbox);
    parent.body.nursery.retain(handle.clone());
    let read = |parent: &mut Agent| {
        parent.ral(
            &SessionScope::default().child(),
            "exarch-agents `read 'helper'",
            5,
        )
    };
    let working = read(&mut parent);
    assert!(
        working.failed && working.text.contains("working"),
        "{}",
        working.text
    );
    handle
        .deliver_report(Status::Replied(FOValue::String {
            value: "published answer".into(),
        }))
        .unwrap();
    let answer = read(&mut parent);
    assert!(
        !answer.failed && answer.text.contains("published answer"),
        "{}",
        answer.text
    );
    assert!(matches!(next_child(&mut parent), (id, Status::Replied(_)) if id == handle.id()));
    close(&helper);
}

#[test]
fn a_queued_report_survives_its_join_and_shares_the_payment_line() {
    let mut parent = trunk(false);
    let helper = parent.fresh_child_named("helper").unwrap();
    let handle = helper.address().clone();
    let reader = parent.seam().reader();
    close(&helper);
    let line = parent.fleet.log.closed_at(handle.id()).unwrap();
    parent.body.nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            drop(helper);
            Teardown {
                failures: Vec::new(),
            }
        })),
    );
    join(&mut parent.body, handle.id());
    assert!(!parent.body.nursery.holds(handle.id()));
    assert!(parent.body.nursery.contains(handle.id()));
    let commits = reader.since(None, 0, Some(line)).unwrap();
    let projected = commits
        .filter_map(|commit| commit.unwrap().1)
        .last()
        .unwrap();
    assert_eq!(projected.number(), line);
    assert!(
        matches!(projected.records().first.value(), Record::Control(Control::Posted(post))
        if matches!(post.sender, Sender::Report { child } if child == handle.id()))
    );
    let post = PostId::of(&projected);
    assert_eq!(parent.address().queued_posts(), [post]);
    let feed = observe(&parent);
    assert!(
        parent.take_exchange().is_some(),
        "joined helper's report remains admissible"
    );
    assert!(records_for(feed.rx(), parent.id()).iter().any(|r| matches!(
        r,
        Record::Display(Display::SubagentDone {
            outcome: Status::Failed(Cause::Ended),
            ..
        })
    )));
}

#[test]
fn human_posts_coalesce_across_an_unconsumed_join() {
    let mut parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    helper.report(Status::Replied(FOValue::Unit));
    let _ = drain_one(&mut parent.mailbox);
    close(&helper);
    let handle = helper.address().clone();
    parent.body.nursery.retain(handle.clone());
    parent.address().steer("one".into(), None).unwrap();
    parent.address().queue_join(handle.id());
    parent.address().steer("two".into(), None).unwrap();
    assert_eq!(parent.address().queued(), ["one\ntwo"]);
    let Next::Hand(mut hand) = parent.mailbox.next(false) else {
        panic!("the join is served first")
    };
    assert_eq!(hand.join().unwrap(), Some(handle.id()));
    drop(hand);
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = parent.mailbox.next(false)
    else {
        panic!("human run")
    };
    let Some(Unit::Input { posts: inputs, .. }) = hand.front() else {
        panic!("an input run")
    };
    assert_eq!(inputs.iter().count(), 2);
    drop(hand.take(Then::Nothing, Vec::new(), None).unwrap());
}
