//! These tests cover exarchate liveness and shutdown races. A zero idle limit has already passed.

use super::*;
use crate::agent_directory::Declined;
use crate::exarchate::Visit;
use crate::record::{Schedule, ScheduleOrigin, Token};
use ral_core::process::RootCause;
use std::time::Instant;

const NOW: Duration = Duration::ZERO;
const LATER: Duration = Duration::from_hours(1);

/// As its owners do before they park.
fn certify(exarchate: &Exarchate) {
    exarchate
        .certify(exarchate.written().unwrap().commit)
        .unwrap();
}

/// Whether an exarchate that has had enough of nothing dissolves.
fn dissolves(root: &AgentMailbox) -> bool {
    let exarchate = root.address().exarchate();
    certify(exarchate);
    exarchate.dissolve_if_idle(NOW).is_none()
}

/// A new window comes.
fn visit(exarchate: &Arc<Exarchate>, starter: bool) -> Result<Visit, Unavailable> {
    let visit = exarchate.visit(starter, &Token::mint().unwrap(), None)?;
    Ok(visit.expect("a new window has no other life"))
}

/// The count that `begin` starts anew, though it ran before.
fn starts_the_count(exarchate: &Exarchate, begin: impl FnOnce()) {
    certify(exarchate);
    std::thread::sleep(Duration::from_millis(20));
    let before = Instant::now();
    begin();
    let left = exarchate.dissolve_if_idle(LATER).expect("not yet");
    assert!(left < LATER, "it counts");
    assert!(left + before.elapsed() >= LATER, "anew: {left:?}");
}

#[test]
fn a_window_holds_it_and_its_going_starts_the_count() {
    let (_dir, root) = mailbox();
    let exarchate = root.address().exarchate().clone();
    let window = visit(&exarchate, false).unwrap();
    assert!(!dissolves(&root));
    starts_the_count(&exarchate, || drop(window));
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
        .unwrap()
        .unwrap();
    assert!(!dissolves(&root));
    assert!(root.unschedule("look", Vec::new()).unwrap());
    assert!(dissolves(&root));
}

#[test]
fn a_background_command_is_looked_at_again_before_it_holds_any_longer() {
    let (_dir, mut root) = mailbox();
    root.quiesced_with(None, true);
    for _ in 0..2 {
        assert!(!dissolves(&root));
        assert!(matches!(root.next(), Next::Look));
        root.quiesced_with(None, true);
    }
    let exarchate = root.address().exarchate().clone();
    starts_the_count(&exarchate, || root.quiesced_with(None, false));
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
    root.quiesced_with(Some(Instant::now()), false);
    starts_the_count(address.exarchate(), || {
        assert!(matches!(root.next(), Next::Wake));
        root.quiesced_with(None, false);
    });
    assert!(dissolves(&root));
}

#[test]
fn an_agent_that_goes_with_a_command_running_starts_the_count() {
    let (_dir, root) = mailbox();
    let helper = helper_of(&root, "task", LATER);
    helper.quiesced_with(None, true);
    starts_the_count(root.address().exarchate(), || helper.retire());
    assert!(dissolves(&root));
}

#[test]
fn a_look_that_is_asked_for_loses_to_a_message() {
    let (_dir, mut root) = mailbox();
    root.quiesced_with(None, true);
    assert!(!dissolves(&root));
    root.address().say("work").unwrap();
    assert!(matches!(root.next(), Next::Take { .. }));
}

/// A helper as any other.
#[test]
fn a_quiesced_agent_is_woken_by_its_shell() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LATER);
    // Its task is taken, so that it quiesces.
    let mut offered = helper.drain().unwrap();
    let _ = offered.take(FollowUp::Nothing, Vec::new(), None).unwrap();
    drop(offered);
    helper.address().post_note();
    assert!(!dissolves(&root));
    assert!(matches!(helper.next(), Next::Take { .. }));
}

#[test]
fn a_lost_shell_wakes_an_agent_once_and_only_where_it_may_and_jobs_ran() {
    let (_dir, mut root) = mailbox();
    let shell = |generation| root.address().worker(generation);
    let (shell, other) = (shell(0), shell(1));
    for (background, wakes, told) in [(false, true, 0), (true, false, 0), (true, true, 1)] {
        root.quiesced_with(None, background);
        other.lost_shell(true);
        assert_eq!(depth(&root, Source::Surface), 0);
        for _ in 0..2 {
            shell.lost_shell(wakes);
            assert_eq!(depth(&root, Source::Surface), told);
        }
    }
    let _job = take_with(&mut root, FollowUp::Job);
    root.quiesced_with(None, true);
    shell.lost_shell(true);
    assert_eq!(
        depth(&root, Source::Surface),
        0,
        "at work, it meets the loss"
    );
}

#[test]
fn whatever_comes_after_the_end_finds_it_gone() {
    let (_dir, root) = mailbox();
    let exarchate = root.address().exarchate().clone();
    assert!(dissolves(&root));
    assert!(visit(&exarchate, false).is_err());
    let _starter = visit(&exarchate, true).unwrap();
    assert!(matches!(
        root.address().say("late"),
        Err(Declined::Ended(_))
    ));
}

#[test]
fn an_exarchate_that_was_told_to_end_lets_no_window_in_either() {
    let (_dir, root) = mailbox();
    let exarchate = root.address().exarchate();
    exarchate.end(RootCause::Cancelled);
    assert!(visit(exarchate, false).is_err());
}

#[test]
fn a_message_is_in_time_to_keep_an_exarchate_or_finds_it_gone() {
    let (_dir, root) = mailbox();
    let exarchate = root.address().exarchate().clone();
    root.address().say("work").unwrap();
    exarchate.end_unless_said_since(0);
    assert!(!exarchate.scope().is_cancelled());
    // Of a resumed one, what was said to it before does not count.
    exarchate.end_unless_said_since(exarchate.written().unwrap().commit);
    assert!(exarchate.scope().is_cancelled());
    assert!(matches!(
        root.address().say("late"),
        Err(Declined::Ended(_))
    ));
}
