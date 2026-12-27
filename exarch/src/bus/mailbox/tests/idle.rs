//! What holds an exarchate, and the race at its end. A limit of zero is one that has passed.

use super::*;
use crate::port::Declined;
use crate::record::{Schedule, ScheduleOrigin};
use std::time::Instant;

const NOW: Duration = Duration::ZERO;
const LATER: Duration = Duration::from_hours(1);

/// How long ago the count began, of an exarchate that says it has `left`.
fn since(left: Duration) -> Duration {
    LATER.saturating_sub(left)
}

/// Whether an exarchate that has had `LATER` enough of nothing dissolves.
fn dissolves(root: &AgentMailbox) -> bool {
    let run = root.address().run();
    run.dissolve_if_idle(NOW).is_none()
}

#[test]
fn a_window_holds_it_and_its_going_starts_the_count() {
    let (_dir, root) = mailbox();
    let run = root.address().run().clone();
    let window = run.visit().unwrap();
    assert!(!dissolves(&root));
    std::thread::sleep(Duration::from_millis(20));
    let before = Instant::now();
    drop(window);
    let left = run.dissolve_if_idle(LATER).expect("not yet");
    assert!(
        since(left) <= before.elapsed(),
        "the count starts anew: {left:?}"
    );
    assert!(dissolves(&root));
}

#[test]
fn a_message_waiting_and_then_the_job_it_opens_hold_it() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("work").unwrap();
    assert!(!dissolves(&root), "a message waits");
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("it is taken up")
    };
    let _ = hand.take(Then::Job, Vec::new(), None).unwrap().unwrap();
    drop(hand);
    assert!(!dissolves(&root), "a job is open");
    assert!(matches!(root.next(), Next::Settled { .. }));
    assert!(dissolves(&root));
}

#[test]
fn a_booked_wakeup_holds_it() {
    let (_dir, root) = mailbox();
    let tomorrow = Schedule {
        prompt: "look".into(),
        trigger: "after 1d".into(),
        cron: None,
        next_unix_ms: u64::MAX,
        fires: 0,
        origin: ScheduleOrigin::Agent,
    };
    root.schedule("look", tomorrow, Vec::new()).unwrap();
    assert!(!dissolves(&root));
    assert!(root.unschedule("look", Vec::new()).unwrap());
    assert!(dissolves(&root));
}

#[test]
fn a_background_command_is_looked_at_again_before_it_holds_any_longer() {
    let (_dir, mut root) = mailbox();
    root.rest_with(None, true);
    for _ in 0..2 {
        assert!(!dissolves(&root));
        assert!(matches!(root.next(), Next::Look));
        root.rest_with(None, true);
    }
    let run = root.address().run().clone();
    std::thread::sleep(Duration::from_millis(20));
    let before = Instant::now();
    root.rest_with(None, false);
    let left = run.dissolve_if_idle(LATER).expect("not yet");
    assert!(
        since(left) <= before.elapsed(),
        "the count starts anew: {left:?}"
    );
    assert!(dissolves(&root));
}

#[test]
fn work_that_opens_no_job_starts_the_count_as_it_is_put_down() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("a command, say").unwrap();
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("it is taken up")
    };
    let _ = hand.take(Then::Nothing, Vec::new(), None).unwrap().unwrap();
    drop(hand);
    std::thread::sleep(Duration::from_millis(20));
    let before = Instant::now();
    address.ring("on".into(), ScheduleId::new(0));
    assert!(matches!(root.next(), Next::Rung));
    let _ = root.take_rung().unwrap();
    let left = address.run().dissolve_if_idle(LATER).expect("not yet");
    assert!(
        since(left) <= before.elapsed(),
        "the count starts anew: {left:?}"
    );
    assert!(dissolves(&root));
}

#[test]
fn an_agent_that_goes_with_a_command_running_starts_the_count() {
    let (_dir, root) = mailbox();
    let helper = helper_of(&root, "task", LATER);
    helper.rest_with(None, true);
    std::thread::sleep(Duration::from_millis(20));
    let before = Instant::now();
    helper.retire();
    let left = root
        .address()
        .run()
        .dissolve_if_idle(LATER)
        .expect("not yet");
    assert!(
        since(left) <= before.elapsed(),
        "the count starts anew: {left:?}"
    );
    assert!(dissolves(&root));
}

#[test]
fn a_look_that_is_asked_for_loses_to_a_message() {
    let (_dir, mut root) = mailbox();
    root.rest_with(None, true);
    assert!(!dissolves(&root));
    root.address().say("work").unwrap();
    assert!(matches!(root.next(), Next::Take { .. }));
}

#[test]
fn a_resting_agent_is_not_held_by_what_it_would_not_take_up() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LATER);
    // Its task is taken, so that it rests.
    let mut hand = helper.drain();
    let _ = hand.take(Then::Nothing, Vec::new(), None).unwrap();
    drop(hand);
    helper.address().post_surface(0, None, Vec::new());
    assert!(dissolves(&root), "it would not take that up");

    let (_dir, root) = mailbox();
    root.address().post_surface(0, None, Vec::new());
    assert!(!dissolves(&root), "an agent that converses would");
}

#[test]
fn whatever_comes_after_the_end_finds_it_gone() {
    let (_dir, root) = mailbox();
    let run = root.address().run().clone();
    assert!(dissolves(&root));
    assert!(run.visit().is_err());
    assert!(matches!(
        root.address().say("late"),
        Err(Declined::Ended(_))
    ));
}

#[test]
fn the_deadline_dissolves_it_and_never_while_a_window_is_there() {
    let (_dir, root) = mailbox();
    let run = root.address().run().clone();
    let window = run.visit().unwrap();
    run.dissolve_when_idle(Duration::from_millis(30));
    std::thread::sleep(Duration::from_millis(150));
    assert!(!run.scope().is_cancelled());
    drop(window);
    eventually(WAIT, || run.scope().is_cancelled().then_some(())).expect("it dissolves");
}
