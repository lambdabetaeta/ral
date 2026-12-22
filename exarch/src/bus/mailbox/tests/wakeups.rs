use super::*;
use crate::record::{Schedule, ScheduleOrigin};

/// How long parked owners are watched for a wake-up that should not come.
const QUIET: Duration = Duration::from_millis(50);

/// Run `next(owing)` on its own thread, and return once it has parked: the desk
/// mark read here is written in the critical section that goes on to wait. The
/// owner's own lines must already be certified. The result hands back the
/// mailbox and what `then` made of the wake.
pub(super) fn park<T: Send + 'static>(
    mut mailbox: AgentMailbox,
    owing: bool,
    then: impl FnOnce(Next<'_>) -> T + Send + 'static,
) -> impl FnOnce() -> (AgentMailbox, T) {
    let address = mailbox.address().clone();
    let marked = move || {
        address
            .inspect(|view| {
                if owing {
                    view.busy()
                } else {
                    view.waiting_for_input()
                }
            })
            .unwrap()
    };
    assert!(!marked(), "the mark must be the parking owner's own");
    let (send, woken) = mpsc::channel();
    std::thread::spawn(move || {
        let outcome = then(mailbox.next(owing));
        let _ = send.send((mailbox, outcome));
    });
    assert!(wait_until(marked), "the owner did not park within {WAIT:?}");
    move || {
        woken
            .recv_timeout(WAIT)
            .expect("the parked owner was not woken, or its thread panicked")
    }
}

#[test]
fn a_cut_root_or_an_ended_run_wakes_a_parked_owner() {
    let seal_run: fn(&AgentAddress) = |address| address.0.journal.run().seal_run();
    for end in [cut, seal_run] {
        let (_dir, root) = mailbox(Admission::Free);
        let address = root.address().clone();
        let woken = park(root, true, |next| matches!(next, Next::Ended));
        end(&address);
        assert!(woken().1);
        assert!(matches!(
            address.steer("too late".into(), None),
            Err(Refused::Ended)
        ));
    }
}

#[test]
fn a_failed_sync_wakes_a_parked_owner() {
    let (_dir, journal, root) = journaled(Admission::Free, "wake-on-sync-failure");
    let writer = helper_of(root.address(), "writer", WAIT);
    let woken = park(root, true, |next| matches!(next, Next::Ended));
    let sibling = &writer.address().0.journal;
    let _ = sibling.emit(Forensic::Cancelled).unwrap();
    journal.before_sync(|| Err(std::io::Error::other("injected sync failure")));
    assert!(sibling.certify().is_err());
    assert!(woken().1);
}

#[test]
fn settled_owners_stay_parked_without_waking_each_other() {
    let (_dir, mut root) = mailbox(Admission::Free);
    let address = root.address().clone();
    let mut helper = helper_of(&address, "task", Duration::from_secs(3600));
    drop(start(&mut root));
    settled(&mut root, false);
    drop(take_with(&mut helper, Then::Job));
    settled(&mut helper, false);
    let root = park(root, false, |next| matches!(next, Next::Ended));
    let helper = park(helper, false, |next| matches!(next, Next::Ended));
    let run = address.0.journal.run();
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

fn book(address: &AgentAddress, label: &str) -> u64 {
    let schedule = Schedule {
        prompt: "wake".into(),
        trigger: "* * * * *".into(),
        cron: Some("* * * * *".into()),
        next_unix_ms: 20,
        fires: 0,
        origin: ScheduleOrigin::Agent,
    };
    address.schedule(label, schedule, Vec::new()).unwrap()
}

#[test]
fn a_fire_sees_a_lent_wakeup_and_advances_without_posting_again() {
    let (_dir, mut root) = mailbox(Admission::Free);
    let address = root.address().clone();
    let booking = book(&address, "tick");
    assert!(
        address
            .fire_schedule("tick", booking, 20, Some(30), "first".into())
            .unwrap()
    );
    let posts = address.queued_posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(booking_of(&address, posts[0]), Some(booking));
    let Next::Take {
        hand,
        exchange: _exchange,
    } = next(&mut root, false)
    else {
        panic!("expected wakeup")
    };
    assert!(
        address
            .fire_schedule("tick", booking, 30, Some(40), "overlap".into())
            .unwrap()
    );
    assert_eq!(address.queued_posts(), posts);
    assert!(
        matches!(take_input(hand, Then::Nothing), (Post { sender: Sender::Wakeup { .. }, text }, _) if text == "first")
    );
    assert!(
        address
            .fire_schedule("tick", booking, 40, None, "last".into())
            .unwrap()
    );
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Wakeup { .. }, text }, _) if text == "last")
    );
    assert!(address.inspect(|view| view.schedules().is_empty()).unwrap());
}

#[test]
fn replacing_a_schedule_does_not_make_an_old_booking_current() {
    let (_dir, root) = mailbox(Admission::Free);
    let address = root.address();
    let old = book(address, "tick");
    assert!(address.unschedule("tick", Vec::new()).unwrap());
    let new = book(address, "tick");
    assert_ne!(old, new);
    assert!(
        !address
            .fire_schedule("tick", old, 20, None, "old".into())
            .unwrap()
    );
    assert_eq!(address.queued_posts(), []);
}

#[test]
fn a_cut_mailbox_neither_rings_nor_fires() {
    let (_dir, root) = mailbox(Admission::Free);
    let address = root.address();
    let booking = book(address, "tick");
    cut(address);
    address.ring("tick".into(), ScheduleId::new(8));
    assert!(address.take_rung().unwrap().is_empty());
    assert!(matches!(
        address.fire_schedule("tick", booking, 20, None, "too late".into()),
        Err(Unavailable::Ended)
    ));
}

/// Let `owner` wait on its one `booking`, then fire that; what it then takes.
fn wait_out(mut owner: AgentMailbox, booking: u64) -> (AgentMailbox, String) {
    let address = owner.address().clone();
    let journal = address.0.journal.clone();
    assert!(!journal.is_synced(), "the owner certifies the booking");
    let waiting = std::thread::spawn(move || {
        let Next::Take {
            hand,
            exchange: _exchange,
        } = next(&mut owner, false)
        else {
            panic!("expected the wakeup")
        };
        let (post, _) = take_input(hand, Then::Job);
        (owner, post.text)
    });
    // It does so only where it is about to park.
    assert!(wait_until(|| journal.is_synced()));
    let fired = address.fire_schedule("tick", booking, 20, None, "tick".into());
    assert!(fired.unwrap());
    waiting.join().unwrap()
}

#[test]
fn a_resting_helper_takes_its_wakeup_and_expires_once_the_booking_is_spent() {
    let (_dir, parent) = mailbox(Admission::Free);
    let mut helper = helper_of(parent.address(), "owed", Duration::ZERO);
    let address = helper.address().clone();
    drop(take_with(&mut helper, Then::Job));
    address
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    settled(&mut helper, false);
    let booking = book(&address, "tick");
    // Its idle limit is spent, so only the booking keeps it.
    let (mut helper, text) = wait_out(helper, booking);
    assert_eq!(text, "tick");
    assert!(matches!(
        next(&mut helper, false),
        Next::Settled {
            stopped: false,
            owes: false
        }
    ));
    assert!(matches!(next(&mut helper, false), Next::Ended));
    assert_eq!(address.home().cause(), Some(CancelCause::TimedOut));
    assert!(address.0.journal.closed_at().is_some());
    assert_eq!(parent.address().queued_posts().len(), 1, "only the report");
}

#[test]
fn a_booking_holds_a_helpers_job_open() {
    let (_dir, parent) = mailbox(Admission::Free);
    let mut helper = helper_of(parent.address(), "owed", WAIT);
    let address = helper.address().clone();
    drop(take_with(&mut helper, Then::Job));
    let job = || address.inspect(|view| view.mail().job()).unwrap();
    let opened = job();
    let booking = book(&address, "tick");
    let (_helper, text) = wait_out(helper, booking);
    assert_eq!(text, "tick");
    assert_eq!(job(), opened, "in the same job");
}
