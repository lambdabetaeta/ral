use super::*;
use crate::bus::Declined;
use crate::record::{Schedule, ScheduleOrigin};
use ral_core::process::RootCause;

/// How long parked owners are watched for a wake-up that should not come.
const QUIET: Duration = Duration::from_millis(50);

/// Run `next()` on its own thread, and return once it has parked: the count
/// read here rises in the critical section that goes on to wait. Nobody else may
/// wait on the run, and the owner's own lines must already be certified. The
/// result hands back the mailbox and what `then` made of the wake.
#[allow(clippy::redundant_closure_for_method_calls)]
pub(super) fn park<T: Send + 'static>(
    mut mailbox: AgentMailbox,
    then: impl FnOnce(Next<'_>) -> T + Send + 'static,
) -> impl FnOnce() -> (AgentMailbox, T) {
    let address = mailbox.address().clone();
    let mark = move || address.run().waits();
    let before = mark();
    let (send, woken) = mpsc::channel();
    std::thread::spawn(move || {
        let outcome = then(mailbox.next());
        let _ = send.send((mailbox, outcome));
    });
    assert!(
        wait_until(|| mark() != before),
        "the owner did not park within {WAIT:?}"
    );
    move || {
        woken
            .recv_timeout(WAIT)
            .expect("the parked owner was not woken, or its thread panicked")
    }
}

#[test]
fn a_cut_root_or_an_ended_run_wakes_a_parked_owner() {
    let exit: fn(&AgentAddress) = |address| address.run().exit_run(RootCause::Cancelled);
    for end in [cut, exit] {
        let (_dir, root) = mailbox();
        let address = root.address().clone();
        let _helper = helper_of(&root, "task", WAIT);
        let woken = park(root, |next| matches!(next, Next::Ended));
        end(&address);
        assert!(woken().1);
        assert!(matches!(address.say("too late"), Err(Declined::Ended(_))));
    }
}

#[test]
fn a_failed_sync_wakes_a_parked_owner() {
    let (_dir, journal, root) = journaled("wake-on-sync-failure");
    let writer = helper_of(&root, "writer", WAIT);
    let woken = park(root, |next| matches!(next, Next::Ended));
    let sibling = &journal_of(writer.address());
    let _ = sibling.emit(Forensic::Cancelled).unwrap();
    journal.before_sync(|| Err(std::io::Error::other("injected sync failure")));
    assert!(sibling.certify().is_err());
    assert!(woken().1);
}

#[test]
fn settled_owners_stay_parked_without_waking_each_other() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let mut helper = helper_of(&root, "task", Duration::from_secs(3600));
    drop(take_with(&mut helper, FollowUp::Job));
    let paid = Status::Replied(FOValue::Unit);
    helper.deliver_report(paid).unwrap();
    settled(&mut helper, false);
    drop(take(&mut root));
    drop(start(&mut root));
    settled(&mut root, false);
    let root = park(root, |next| matches!(next, Next::Ended));
    let helper = park(helper, |next| matches!(next, Next::Ended));
    let run = address.run();
    let parked = run.notifications();
    run.wake();
    assert!(
        eventually(QUIET, || (run.notifications() != parked + 1).then_some(())).is_none(),
        "one wake must be the only notification"
    );
    cut(&address);
    assert!(root().1);
    assert!(helper().1);
}

fn book(owner: &AgentMailbox, label: &str) -> u64 {
    let schedule = Schedule {
        prompt: "wake".into(),
        trigger: "* * * * *".into(),
        cron: Some("* * * * *".into()),
        next_unix_ms: 20,
        fires: 0,
        origin: ScheduleOrigin::Agent,
        event: None,
    };
    owner
        .schedule(label, schedule, Vec::new(), &SessionScope::default())
        .unwrap()
}

#[test]
fn a_fire_sees_a_taken_wakeup_and_advances_without_posting_again() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let booking = book(&root, "tick");
    assert!(
        root.fire_schedule("tick", booking, 20, Some(30), Some("first".into()))
            .unwrap()
    );
    let posts = address.queued_posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(booking_of(&address, posts[0]), Some(booking));
    let Next::Take {
        offered,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("expected wakeup")
    };
    assert!(
        offered
            .mailbox
            .fire_schedule("tick", booking, 30, Some(40), Some("overlap".into()))
            .unwrap()
    );
    assert_eq!(address.queued_posts(), posts);
    assert!(
        matches!(take_input(offered, FollowUp::Nothing), (Post { sender: Sender::Wakeup { .. }, text, .. }, _) if text == "first")
    );
    assert!(
        root.fire_schedule("tick", booking, 40, None, Some("last".into()))
            .unwrap()
    );
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Wakeup { .. }, text, .. }, _) if text == "last")
    );
    assert!(address.inspect(|view| view.schedules().is_empty()).unwrap());
}

#[test]
fn replacing_a_schedule_does_not_make_an_old_booking_current() {
    let (_dir, root) = mailbox();
    let address = root.address();
    let old = book(&root, "tick");
    assert!(root.unschedule("tick", Vec::new()).unwrap());
    let new = book(&root, "tick");
    assert_ne!(old, new);
    assert!(
        !root
            .fire_schedule("tick", old, 20, None, Some("old".into()))
            .unwrap()
    );
    assert_eq!(address.queued_posts(), []);
}

#[test]
fn a_cut_mailbox_neither_rings_nor_fires() {
    let (_dir, root) = mailbox();
    let address = root.address();
    let booking = book(&root, "tick");
    cut(address);
    address.ring("tick".into(), ScheduleId::new(8));
    assert!(root.take_fired().unwrap().is_empty());
    assert!(matches!(
        root.fire_schedule("tick", booking, 20, None, Some("too late".into())),
        Err(Unavailable::Ended)
    ));
}

/// Let `owner` wait on its one `booking`, then fire that; what it then takes.
fn wait_out(mut owner: AgentMailbox, booking: u64) -> (AgentMailbox, String) {
    let address = owner.address().clone();
    let journal = journal_of(&address);
    assert!(!journal.is_synced(), "the owner certifies the booking");
    let waiting = std::thread::spawn(move || {
        let Next::Take {
            offered,
            exchange: _exchange,
        } = owner.next()
        else {
            panic!("expected the wakeup")
        };
        let (post, _) = take_input(offered, FollowUp::Job);
        (owner, post.text)
    });
    // It does so only where it is about to park.
    assert!(wait_until(|| journal.is_synced()));
    let fired = address
        .as_owner()
        .fire_schedule("tick", booking, 20, None, Some("tick".into()));
    assert!(fired.unwrap());
    waiting.join().unwrap()
}

#[test]
fn a_resting_helper_takes_its_wakeup_and_expires_once_the_booking_is_spent() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "owed", Duration::ZERO);
    let address = helper.address().clone();
    drop(take_with(&mut helper, FollowUp::Job));
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    settled(&mut helper, false);
    let booking = book(&helper, "tick");
    // Its idle limit is spent, so only the booking keeps it.
    let (mut helper, text) = wait_out(helper, booking);
    assert_eq!(text, "tick");
    assert!(matches!(
        helper.next(),
        Next::Settled {
            stopped: false,
            owes: false
        }
    ));
    assert!(matches!(helper.next(), Next::Ended));
    assert_eq!(address.home().cause(), Some(CancelCause::TimedOut));
    assert!(journal_of(&address).closed_at().is_some());
    assert_eq!(parent.address().queued_posts().len(), 1, "only the report");
}

#[test]
fn a_booking_holds_a_helpers_job_open() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "owed", WAIT);
    let address = helper.address().clone();
    drop(take_with(&mut helper, FollowUp::Job));
    let job = || address.inspect(|view| view.mail().job()).unwrap();
    let opened = job();
    let booking = book(&helper, "tick");
    let (_helper, text) = wait_out(helper, booking);
    assert_eq!(text, "tick");
    assert_eq!(job(), opened, "in the same job");
}

#[test]
fn expiry_spares_a_helper_with_something_to_do_and_ends_one_at_rest() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", WAIT);
    let address = helper.address().clone();
    assert!(!root.expire(&address).unwrap(), "a post waits");
    drop(take_with(&mut helper, FollowUp::Job));
    assert!(!root.expire(&address).unwrap(), "it works");
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    settled(&mut helper, false);
    // A worker's word is not taken up at rest, and holds nothing.
    address.post_surface(0, None, Vec::new());
    assert_eq!(address.queued_posts().len(), 1);
    let parked = park(helper, |next| matches!(next, Next::Ended));
    assert!(root.expire(&address).unwrap());
    assert!(parked().1);
    assert!(journal_of(&address).closed_at().is_some());
    assert!(root.expire(&address).unwrap(), "it has ended");
}
