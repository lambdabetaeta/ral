use super::*;
use crate::exarchate::Declined;
use crate::record::{Schedule, ScheduleOrigin};
use crate::schedule::Cron;
use jiff::Timestamp;
use ral_core::process::RootCause;

/// How long parked owners are watched for a wake-up that should not come.
const QUIET: Duration = Duration::from_millis(50);

/// Run `next()` on its own thread, and return once it has parked: the count
/// read here rises in the critical section that goes on to wait. Nobody else may
/// wait on the exarchate, and the owner's own lines must already be certified. The
/// result hands back the mailbox and what `then` made of the wake.
#[allow(clippy::redundant_closure_for_method_calls)]
pub(super) fn park<T: Send + 'static>(
    mut mailbox: AgentMailbox,
    then: impl FnOnce(Next<'_>) -> T + Send + 'static,
) -> impl FnOnce() -> (AgentMailbox, T) {
    let address = mailbox.address().clone();
    let mark = move || address.exarchate().waits();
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
fn a_cut_root_or_an_ended_exarchate_wakes_a_parked_owner() {
    let exit: fn(&AgentAddress) = |address| address.exarchate().end(RootCause::Cancelled);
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
    let exarchate = address.exarchate();
    let parked = exarchate.notifications();
    exarchate.wake();
    assert!(
        eventually(QUIET, || (exarchate.notifications() != parked + 1)
            .then_some(()))
        .is_none(),
        "one wake must be the only notification"
    );
    cut(&address);
    assert!(root().1);
    assert!(helper().1);
}

fn schedule(next_unix_ms: u64, cron: Option<&str>) -> Schedule {
    Schedule {
        prompt: "wake".into(),
        trigger: cron.unwrap_or("after 1s").into(),
        cron: cron.map(|expr| Cron::parse(expr).unwrap()),
        next_unix_ms,
        fires: 0,
        origin: ScheduleOrigin::Agent,
    }
}

fn book(owner: &AgentMailbox, label: &str, schedule: Schedule) {
    owner
        .schedule(label, schedule, Vec::new(), &SessionScope::default())
        .unwrap()
        .unwrap();
}

fn ms(at: u64) -> Timestamp {
    Timestamp::from_millisecond(i64::try_from(at).unwrap()).unwrap()
}

/// The next instant and the fires of the booking `label`.
fn booked(address: &AgentAddress, label: &str) -> Option<(u64, u64)> {
    address
        .inspect(|view| {
            let schedule = view.schedules().get(label)?;
            Some((schedule.next_unix_ms, schedule.fires))
        })
        .unwrap()
}

#[test]
fn a_fire_sees_a_taken_wakeup_and_advances_without_posting_again() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    book(&root, "tick", schedule(20, Some("* * * * *")));
    root.fire_at(ms(20)).unwrap();
    let posts = address.queued_posts();
    assert_eq!(posts.len(), 1);
    let number = address
        .inspect(|view| view.schedules().booked("tick"))
        .unwrap();
    assert_eq!(booking_of(&address, posts[0]), number);
    let Next::Take {
        offered,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("expected wakeup")
    };
    // Its next instant is long past, so taking the wakeup up fired it anew.
    let (due, fires) = booked(&address, "tick").expect("it recurs");
    offered.mailbox.fire_at(ms(due)).unwrap();
    assert_eq!(booked(&address, "tick").map(|(_, n)| n), Some(fires + 1));
    assert_eq!(
        address.queued_posts(),
        posts,
        "one is pending, so no second"
    );
    assert!(matches!(
        take_input(offered, FollowUp::Nothing),
        (
            Post {
                sender: Sender::Wakeup { .. },
                ..
            },
            _
        )
    ));
}

/// A machine that slept, and a clock set back.
#[test]
fn a_booking_long_past_fires_once_and_a_clock_set_back_fires_nothing() {
    let (_dir, root) = mailbox();
    let address = root.address().clone();
    book(&root, "tick", schedule(20, Some("* * * * *")));
    let now = Timestamp::now();
    root.fire_at(now).unwrap();
    let (next, fires) = booked(&address, "tick").expect("it recurs");
    assert!(next > crate::schedule::unix_ms(now));
    assert_eq!((fires, address.queued_posts().len()), (1, 1));
    let written = address.exarchate().written().unwrap();
    root.fire_at(now).unwrap();
    root.fire_at(ms(20)).unwrap();
    assert_eq!(address.exarchate().written().unwrap(), written);
}

#[test]
fn a_booking_bounds_the_park_and_a_held_one_does_not() {
    let (_dir, root) = mailbox();
    let address = root.address().clone();
    let later = crate::schedule::unix_ms(Timestamp::now()) + 7_200_000;
    book(&root, "tick", schedule(later, None));
    assert_eq!(address.park_for(), Some(crate::schedule::WALL_CHECK));
    book(&root, "past", schedule(20, None));
    assert!(address.as_owner().hold(true), "the fuse blows");
    assert_eq!(address.park_for(), Some(Duration::MAX));
}

#[test]
fn a_cut_mailbox_fires_nothing() {
    let (_dir, root) = mailbox();
    let address = root.address();
    book(&root, "tick", schedule(20, None));
    cut(address);
    let written = address.exarchate().written().unwrap();
    drop(root.fire_at(Timestamp::now()));
    assert_eq!(address.exarchate().written().unwrap(), written);
    assert_eq!(address.queued_posts(), []);
}

/// Let `owner` wait out its booking `tick`; what it then takes.
fn wait_out(mut owner: AgentMailbox) -> (AgentMailbox, String) {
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
    waiting.join().unwrap()
}

/// A one-shot due a moment from now.
fn soon() -> Schedule {
    schedule(crate::schedule::unix_ms(Timestamp::now()) + 1_000, None)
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
    book(&helper, "tick", soon());
    // Its idle limit is spent, so only the booking keeps it.
    let (mut helper, text) = wait_out(helper);
    assert!(text.ends_with("wake"), "{text}");
    settled(&mut helper, false);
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
    book(&helper, "tick", soon());
    let (_helper, text) = wait_out(helper);
    assert!(text.ends_with("wake"), "{text}");
    assert_eq!(job(), opened, "in the same job");
}

#[test]
fn a_stopped_helpers_timer_fires() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "owed", Duration::ZERO);
    drop(take_with(&mut helper, FollowUp::Job));
    let later = crate::schedule::unix_ms(Timestamp::now()) + 7_200_000;
    book(&helper, "tick", schedule(later, None));
    assert!(helper.address().stop_current());
    settled(&mut helper, true);
    helper.fire_at(ms(later)).unwrap();
    let ((post, _), _exchange) = take(&mut helper);
    assert!(matches!(post.sender, Sender::Wakeup { .. }));
}

#[test]
fn a_wakeup_says_it_was_missed_only_past_a_minute() {
    let (_dir, root) = mailbox();
    let address = root.address().clone();
    for (label, late) in [("prompt", 5_000), ("slept", 61_000)] {
        book(&root, label, schedule(1_000, None));
        root.fire_at(ms(1_000 + late)).unwrap();
    }
    let texts: Vec<String> = address
        .inspect(|view| {
            let posts = view.mail().pending();
            posts.map(|(_, post)| post.text.clone()).collect()
        })
        .unwrap();
    assert!(!texts[0].contains("missed at"), "{texts:?}");
    assert!(texts[1].contains("missed at"), "{texts:?}");
}
