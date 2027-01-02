use super::*;
use crate::exarchate::{Declined, UserAction};
use crate::failure::{BoardFailure, ExarchFailure};
use crate::record::{Audience, Dismisser, Life, LocalControl, Schedule, ScheduleOrigin};
use ral_core::process::CancelCause;
use std::time::Instant;

fn life(of: &AgentAddress) -> Life {
    of.inspect(|view| view.mail().life()).unwrap()
}

/// Dismissed by the person.
fn dismissed(of: &AgentAddress) {
    of.act(UserAction::Dismiss).unwrap();
}

fn ends_its_shell(of: &mut AgentMailbox) {
    assert!(matches!(of.next(), Next::EndShell));
    of.shell_ended();
}

/// Due long ago.
fn book(owner: &AgentMailbox) {
    let due = Schedule {
        prompt: "look".into(),
        trigger: "after 1s".into(),
        cron: None,
        next_unix_ms: 1,
        fires: 0,
        origin: ScheduleOrigin::Agent,
    };
    (owner.schedule("look", due, Vec::new(), &SessionScope::default()))
        .unwrap()
        .unwrap();
}

/// What was under way in its shell does nothing more, not even for the message that wakes it, which
/// is read once the shell has ended.
#[test]
fn a_dismissal_strikes_at_once_and_a_waking_word_waits_for_the_shell() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "task", WAIT);
    let address = helper.address().clone();
    let _ = drain(&mut helper);
    let exchange = start(&mut helper);
    let worker = address.worker(0);
    let _peer = peer_post(&helper, "unread");
    let mut offered = helper.drain().unwrap();
    assert!(offered.front().is_some());
    dismissed(&address);
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    address.say("again").unwrap();
    let taken = offered.take(FollowUp::Nothing, Vec::new(), None).unwrap();
    assert!(taken.is_none() && offered.front().is_none());
    drop(offered);
    assert!(drain(&mut helper).is_empty());

    let note = || said(Audience::Public, "#note".into());
    let pin = || LocalControl::Pinned {
        key: "k".into(),
        card: None,
    };
    assert!(worker.post(note(), false).is_err() && helper.post(note(), true).is_err());
    assert!(helper.side_row(row("late")).is_err() && helper.may_act().is_err());
    assert!(helper.control(pin(), Vec::new()).is_err());
    assert!(
        helper.fence(rows("late")).is_err(),
        "no shell shares a generation"
    );
    assert!(helper.reply(FOValue::Unit, row("reply")).is_err());
    assert!(helper.unschedule("none", Vec::new()).is_ok_and(|was| !was));

    ends_its_shell(&mut helper);
    let ((post, _), _exchange) = take_with(&mut helper, FollowUp::Job);
    assert_eq!(post.text, "again");
    assert!(helper.control(pin(), Vec::new()).is_ok());
    assert!(worker.side_row(row("late")).is_err(), "of the shell before");
}

/// Neither its timer, its unread mail nor a question of exarch's own moves it, or holds open the exarchate or the limit of any
/// helper; and it takes no command.
#[test]
fn a_dismissed_agent_stays_still_until_its_limit_ends_it() {
    let (_dir, mut root) = mailbox();
    let side = super::acceptance::opened(&mut root, SessionScope::default().child());
    let exarchate = root.address().exarchate().clone();
    let limit = Duration::from_millis(100);
    let mut helper = helper_of(&side, "task", limit);
    let mut below = helper_of(&helper, "errand", WAIT);
    let mut side = side;
    for agent in [&side, &helper, &below] {
        book(agent);
        agent.address().post_note();
    }
    dismissed(side.address());
    let busy = || exarchate.engaged_below(side.id()).len();
    assert_eq!(busy(), 2, "their shells are still to end");
    ends_its_shell(&mut helper);
    ends_its_shell(&mut below);
    assert_eq!(busy(), 0);
    ends_its_shell(&mut side);
    side.quiesced_with(Some(Instant::now()), false);
    for agent in [&side, &below] {
        let left = agent.address().park_for().expect("nothing to do");
        assert!(left > limit, "no timer is waited for");
    }
    let command = UserAction::Command(AgentCommand::Context);
    let why = side.address().act(command).unwrap_err();
    assert_eq!(
        why.to_string(),
        "`second` was dismissed: write to it to wake it"
    );
    exarchate
        .certify(exarchate.written().unwrap().commit)
        .unwrap();
    assert!(
        exarchate
            .dissolve_if_idle(Duration::from_hours(1))
            .is_some()
    );
    assert!(matches!(helper.next(), Next::Ended));
    assert!(matches!(below.next(), Next::Ended));
    let first = root.address().act(UserAction::Dismiss);
    assert!(matches!(first, Err(Declined::First(_))));
}

/// The one who waits hears it at once, and is not told again.
#[test]
fn a_persons_dismissal_ends_an_await_and_an_agents_waits_for_every_shell_below() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "task", WAIT);
    let address = helper.address().clone();
    let (id, scope) = (helper.id(), SessionScope::default());
    let _task = take_with(&mut helper, FollowUp::Job);
    let ended = std::thread::scope(|threads| {
        let waiter = threads.spawn(|| parent.settled(id, &scope));
        assert!(wait_until(|| parent.awaited() == 1));
        dismissed(&address);
        waiter.join().unwrap()
    });
    let (_, status) = ended.unwrap().unwrap().expect("how it ended");
    assert_eq!(status, Status::Failed(Cause::Dismissed));
    assert_eq!(parent.queued_posts(), []);
    ends_its_shell(&mut helper);

    let mut below = helper_of(&helper, "errand", WAIT);
    std::thread::scope(|threads| {
        let dismissal = threads.spawn(|| parent.dismiss(id, |_| row("dismiss"), &scope));
        ends_its_shell(&mut helper);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!dismissal.is_finished(), "one shell is still to end");
        ends_its_shell(&mut below);
        assert!(dismissal.join().unwrap().unwrap());
    });
    assert_eq!(parent.queued_posts(), [], "it knows what it did");
    assert_eq!(life(&address), Life::Dismissed { by_person: true });
}

/// The author's dismissal comes after its post is on the board: that wakes nobody any more.
#[test]
fn a_post_wakes_whom_its_author_may_wake_as_its_line_is_written() {
    let (_dir, root) = mailbox();
    let mid = helper_of(&root, "task", WAIT);
    let below = helper_of(&mid, "errand", WAIT);
    let tag = format!("@{} go on", below.name());
    let mentions = || [(below.name().to_owned(), below.id())].into();
    let by = |agent: AgentId| {
        let rows = Vec::new();
        Dismisser::Agent { agent, rows }
    };
    let private = || said(Audience::Private, tag.clone());
    mid.publish(private(), mentions(), [].into(), None, |guard, posting| {
        let _ = guard.dismiss(by(root.id()), mid.id())?;
        mid.tell(guard, posting)
    })
    .unwrap();
    assert_eq!(life(below.address()), Life::Dismissed { by_person: false });
    mid.shell_ended();
    post(&root, mid.address(), "go on");
    assert_eq!(life(mid.address()), Life::Idle);
    assert!(owes(mid.address()));

    dismissed(below.address());
    let refused = mid.post(private(), true);
    assert!(matches!(
        refused,
        Err(ExarchFailure::Board(BoardFailure::NotTaggable { .. }))
    ));
}

/// A `/new` that it overtakes bears nobody.
#[test]
fn a_birth_that_a_dismissal_overtakes_is_not_written() {
    let (_dir, mut root) = mailbox();
    let mut side = super::acceptance::opened(&mut root, SessionScope::default().child());
    let address = side.address().clone();
    let open = UserAction::Command(AgentCommand::New { name: None });
    let _ = address.act(open).unwrap();
    let Next::Command {
        mut offered,
        within,
    } = side.next()
    else {
        panic!("expected a command")
    };
    dismissed(&address);
    assert!(within.is_cancelled());
    let exarchate = address.exarchate();
    let before = exarchate.written().unwrap();
    let id = exarchate.allocate().unwrap();
    let returns = ReportsTo::Human { returns: false };
    let who = identity(id, "third", SessionScope::default().child(), returns);
    let name = exarchate.hold_name(id, &who.name);
    let born = offered.take_by(|owner, command| {
        let kind = BirthKind::New { command };
        let system = "system".into();
        owner.birth(
            (name, who),
            started("third"),
            kind,
            system,
            Vec::new(),
            &within,
        )
    });
    assert!(matches!(born, Err(Unavailable::Ended)));
    assert_eq!(exarchate.written().unwrap(), before);
}
