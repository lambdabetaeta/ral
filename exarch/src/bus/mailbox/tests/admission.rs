use super::*;
use crate::bus::Declined;
use crate::record::SeedKind;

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
            assert!(matches!(root.next(), Next::Fired(_)));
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
            assert!(matches!(root.next(), Next::Fired(_)));
        }
    }
}

#[test]
fn resting_helpers_refuse_peers_but_take_a_parent_message() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "first", WAIT);
    let peer = helper_of(&root, "peer", WAIT);
    let address = helper.address().clone();
    let _ = take(&mut helper);
    assert!(matches!(
        peer.message(&address, "peer", |_| row("refused")),
        Err(Refused::Resting)
    ));
    root.message(&address, "allowed", |_| row("message"))
        .unwrap();
    assert!(
        matches!(take_with(&mut helper, FollowUp::Job).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with("]\nallowed\n[/EXARCH]"))
    );
    peer.message(&address, "while working", |_| row("message"))
        .unwrap();
    assert!(
        matches!(take(&mut helper).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with("]\nwhile working\n[/EXARCH]"))
    );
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
fn a_parent_message_racing_expiry_is_taken_or_refused() {
    for _ in 0..8 {
        let (_dir, root) = mailbox();
        let mut helper = helper_of(&root, "initial", Duration::ZERO);
        let address = helper.address().clone();
        let _task = take(&mut helper);
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            let posting = scope.spawn(|| {
                start.wait();
                root.message(&address, "racing", |_| row("message"))
            });
            start.wait();
            let was_taken = match helper.next() {
                Next::Take { offered, .. } => {
                    matches!(take_input(offered, FollowUp::Nothing), (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with("]\nracing\n[/EXARCH]"))
                }
                Next::Ended => false,
                _ => panic!("expected input or end"),
            };
            assert_eq!(was_taken, posting.join().unwrap().is_ok());
        });
    }
}
