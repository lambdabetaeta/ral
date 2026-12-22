use super::*;
use crate::record::{Schedule, ScheduleOrigin};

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
    let mut root = mailbox(Admission::Free);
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
    assert!(matches!(take_input(hand, Then::Nothing), Input::Wakeup { text } if text == "first"));
    assert!(
        address
            .fire_schedule("tick", booking, 40, None, "last".into())
            .unwrap()
    );
    assert!(matches!(take(&mut root).0, Input::Wakeup { text, .. } if text == "last"));
    assert!(address.inspect(|view| view.schedules().is_empty()).unwrap());
}

#[test]
fn replacing_a_schedule_does_not_make_an_old_booking_current() {
    let root = mailbox(Admission::Free);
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
    let root = mailbox(Admission::Free);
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
