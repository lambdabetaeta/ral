use super::*;
use crate::bus::Declined;
use crate::record::posting::Said;
use crate::record::{Audience, SeedKind};

#[test]
fn a_staged_seed_precedes_a_ring_but_a_bar_still_allows_draining_the_ring() {
    for barred in [false, true] {
        let (_dir, mut root) = mailbox();
        let address = root.address().clone();
        address
            .stage_for_test(SeedKind::Continue, "continue".into())
            .unwrap();
        let bar = barred.then(|| address.run().bar(address.id()));
        address.ring("timer".into(), ScheduleId::new(1));
        if bar.is_some() {
            assert!(matches!(root.next(), Next::Fired));
            assert_eq!(root.take_fired().unwrap().len(), 1);
        }
        drop(bar);
        assert!(matches!(
            take_with(&mut root, FollowUp::Job).0,
            (
                Post {
                    sender: Sender::Seed(SeedKind::Continue),
                    ..
                },
                _
            )
        ));
        if !barred {
            assert!(matches!(root.next(), Next::Fired));
        }
    }
}

#[test]
fn a_resting_helper_wakes_for_a_peer_that_it_owes_nothing() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "first", WAIT);
    let peer = helper_of(&root, "peer", WAIT);
    let address = helper.address().clone();
    let _ = take(&mut helper);
    helper.deliver_report(Status::Stopped).unwrap();
    let told = root.address().queued_posts().len();
    post(&peer, &address, "wake");
    assert!(
        matches!(take_with(&mut helper, FollowUp::Job).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with(" wake"))
    );
    assert!(!owes(&address));
    settled(&mut helper, false);
    assert_eq!(root.address().queued_posts().len(), told);
}

#[test]
fn idle_expiry_decides_after_settlement_and_refuses_later_input() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "owed", Duration::ZERO);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    settled(&mut helper, false);
    assert!(matches!(helper.next(), Next::Ended));
    assert_eq!(address.home().cause(), Some(CancelCause::TimedOut));
    assert!(matches!(address.say("too late"), Err(Declined::Ended(_))));
    let close = journal_of(&address).closed_at().unwrap();
    journal_of(&address).assert_synced_through(close);
}

#[test]
fn a_parent_post_racing_expiry_is_taken_or_untold() {
    for _ in 0..8 {
        let (_dir, root) = mailbox();
        let mut helper = helper_of(&root, "initial", Duration::ZERO);
        let address = helper.address().clone();
        let _task = take(&mut helper);
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            let posting = scope.spawn(|| {
                start.wait();
                let said = Said {
                    audience: Audience::Private,
                    text: format!("@{} racing", address.name()),
                    value: None,
                };
                root.post(said, true)
            });
            start.wait();
            let was_taken = match helper.next() {
                Next::Take { offered, .. } => {
                    matches!(take_input(offered, FollowUp::Nothing), (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with(" racing"))
                }
                Next::Ended => false,
                _ => panic!("expected input or end"),
            };
            assert!(posting.join().unwrap().is_ok() || !was_taken);
        });
    }
}
