//! These tests cover run liveness and shutdown races. A zero idle limit has already passed.

use super::*;
use crate::agent_directory::Declined;
use crate::bus::{AgentLog, UserAction, Visit};
use crate::record::{Schedule, ScheduleOrigin, Token};
use ral_core::data::FOValue;
use ral_core::process::RootCause;
use std::time::Instant;

const NOW: Duration = Duration::ZERO;
const LATER: Duration = Duration::from_hours(1);

/// As its owners do before they park.
fn certify(run: &Run) {
    run.certify(run.written().unwrap().commit).unwrap();
}

/// Whether an exarchate that has had enough of nothing dissolves.
fn dissolves(root: &AgentMailbox) -> bool {
    let run = root.address().run();
    certify(run);
    run.dissolve_if_idle(NOW).is_none()
}

/// A new window comes.
fn visit(run: &Arc<Run>, starter: bool) -> Result<Visit, Unavailable> {
    let visit = run.visit(starter, &Token::mint().unwrap(), None)?;
    Ok(visit.expect("a new window has no other life"))
}

/// The count that `begin` starts anew, though it ran before.
fn starts_the_count(run: &Run, begin: impl FnOnce()) {
    certify(run);
    std::thread::sleep(Duration::from_millis(20));
    let before = Instant::now();
    begin();
    let left = run.dissolve_if_idle(LATER).expect("not yet");
    assert!(left < LATER, "it counts");
    assert!(left + before.elapsed() >= LATER, "anew: {left:?}");
}

#[test]
fn a_window_holds_it_and_its_going_starts_the_count() {
    let (_dir, root) = mailbox();
    let run = root.address().run().clone();
    let window = visit(&run, false).unwrap();
    assert!(!dissolves(&root));
    starts_the_count(&run, || drop(window));
    assert!(dissolves(&root));
}

#[test]
fn a_message_waiting_and_then_the_job_it_opens_hold_it() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("work").unwrap();
    assert!(!dissolves(&root), "a message waits");
    let Next::Take {
        mut offered,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("it is taken up")
    };
    let _ = offered
        .take(FollowUp::Job, Vec::new(), None)
        .unwrap()
        .unwrap();
    drop(offered);
    assert!(!dissolves(&root), "a job is open");
    assert!(matches!(root.next(), Next::Settled));
    assert!(dissolves(&root));
}

#[test]
fn a_helper_that_was_cleared_after_long_work_is_not_expired_at_once() {
    let (dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LATER);
    let address = helper.address().clone();
    let _ = helper.drain().take(FollowUp::Nothing, Vec::new(), None);
    helper.reply(FOValue::Unit, row("reply")).unwrap().unwrap();
    address
        .act(UserAction::Command(AgentCommand::Clear))
        .unwrap();
    let journal = journal_of(&address);
    let first = commits(&journal).remove(0);
    let mut log = AgentLog::born(journal, &dir, &started("helper"), &first, None);
    let Next::Command {
        mut offered,
        within,
    } = helper.next()
    else {
        panic!("expected the clear")
    };
    let cleared = Instant::now();
    offered
        .take_by(|owner, post| owner.clear(post, &mut log, &within))
        .unwrap();
    let anew =
        |view: &crate::bus::View<'_>| view.rest_since().is_some_and(|since| since >= cleared);
    assert!(address.inspect(anew).unwrap());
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
    root.schedule("look", tomorrow, Vec::new(), &SessionScope::default())
        .unwrap();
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
    starts_the_count(&run, || root.rest_with(None, false));
    assert!(dissolves(&root));
}

#[test]
fn work_that_opens_no_job_starts_the_count_as_it_is_put_down() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("a command, say").unwrap();
    let Next::Take {
        mut offered,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("it is taken up")
    };
    let _ = offered
        .take(FollowUp::Nothing, Vec::new(), None)
        .unwrap()
        .unwrap();
    drop(offered);
    starts_the_count(address.run(), || {
        address.ring("on".into(), ScheduleId::new(0));
        assert!(matches!(root.next(), Next::Fired));
        let _ = root.take_fired().unwrap();
    });
    assert!(dissolves(&root));
}

#[test]
fn an_agent_that_goes_with_a_command_running_starts_the_count() {
    let (_dir, root) = mailbox();
    let helper = helper_of(&root, "task", LATER);
    helper.rest_with(None, true);
    starts_the_count(root.address().run(), || helper.retire());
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
    let mut offered = helper.drain();
    let _ = offered.take(FollowUp::Nothing, Vec::new(), None).unwrap();
    drop(offered);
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
    assert!(visit(&run, false).is_err());
    let _starter = visit(&run, true).unwrap();
    assert!(matches!(
        root.address().say("late"),
        Err(Declined::Ended(_))
    ));
}

#[test]
fn a_run_that_was_told_to_end_lets_no_window_in_either() {
    let (_dir, root) = mailbox();
    let run = root.address().run();
    run.exit_run(RootCause::Cancelled);
    assert!(visit(run, false).is_err());
}

#[test]
fn a_message_is_in_time_to_keep_a_run_or_finds_it_gone() {
    let (_dir, root) = mailbox();
    let run = root.address().run().clone();
    root.address().say("work").unwrap();
    run.end_unless_said_since(0);
    assert!(!run.scope().is_cancelled());
    // Of a resumed one, what was said to it before does not count.
    run.end_unless_said_since(run.written().unwrap().commit);
    assert!(run.scope().is_cancelled());
    assert!(matches!(
        root.address().say("late"),
        Err(Declined::Ended(_))
    ));
}

#[test]
fn the_deadline_dissolves_it_and_never_while_a_window_is_there() {
    let (_dir, root) = mailbox();
    let run = root.address().run().clone();
    let window = visit(&run, false).unwrap();
    let idle = Duration::from_millis(30);
    Run::dissolve_when_idle(Arc::downgrade(&run), idle, idle);
    std::thread::sleep(Duration::from_millis(150));
    assert!(!run.scope().is_cancelled());
    drop(window);
    eventually(WAIT, || run.scope().is_cancelled().then_some(())).expect("it dissolves");
}
