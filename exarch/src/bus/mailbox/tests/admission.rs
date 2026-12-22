use super::*;
use crate::record::SeedKind;

#[test]
fn a_gated_root_holds_text_but_runs_commands_before_release() {
    let (_dir, mut root) = mailbox(Admission::Gated);
    let address = root.address().clone();
    address.steer("wait for release".into(), None).unwrap();
    address.command(Command::Read(Read::Resources)).unwrap();
    assert!(matches!(
        next_command(&mut root),
        Command::Read(Read::Resources)
    ));
    assert_eq!(address.queued(), ["wait for release"]);
    assert!(address.release());
    assert!(
        matches!(take_with(&mut root, Then::Job).0, (Post { sender: Sender::Human { .. }, text }, _) if text == "wait for release")
    );
    settled(&mut root, false);
    assert_eq!(address.revoke(), Some(Gate::Shut));
    cut(&address);
    assert!(!address.release());
}

#[test]
fn a_staged_seed_precedes_a_ring_but_a_hold_still_allows_draining_the_ring() {
    for held in [false, true] {
        let (_dir, mut root) = mailbox(Admission::Gated);
        let address = root.address().clone();
        address
            .stage_for_test(SeedKind::Continue, "continue".into())
            .unwrap();
        let hold = held.then(|| address.0.journal.run().try_hold().unwrap());
        address.ring("timer".into(), ScheduleId::new(1));
        if hold.is_some() {
            assert!(matches!(next(&mut root, false), Next::Rung));
            assert_eq!(address.take_rung().unwrap().len(), 1);
        }
        drop(hold);
        assert!(matches!(
            take_with(&mut root, Then::Job).0,
            (
                Post {
                    sender: Sender::Seed(SeedKind::Continue),
                    ..
                },
                _
            )
        ));
        if !held {
            assert!(matches!(next(&mut root, false), Next::Rung));
        }
    }
}

#[test]
fn resting_helpers_refuse_peers_but_take_a_parent_message() {
    let (_dir, root) = mailbox(Admission::Free);
    let mut helper = helper_of(root.address(), "first", WAIT);
    let peer = helper_of(root.address(), "peer", WAIT);
    let address = helper.address().clone();
    let _ = take(&mut helper);
    assert!(matches!(
        peer.address()
            .message(&address, "peer", |_| rows("refused")),
        Err(Refused::Resting)
    ));
    root.address()
        .message(&address, "allowed", |_| rows("message"))
        .unwrap();
    assert!(
        matches!(take_with(&mut helper, Then::Job).0, (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\nallowed\n[/EXARCH]"))
    );
    peer.address()
        .message(&address, "while working", |_| rows("message"))
        .unwrap();
    assert!(
        matches!(take(&mut helper).0, (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\nwhile working\n[/EXARCH]"))
    );
}

#[test]
fn idle_expiry_decides_after_settlement_and_refuses_later_input() {
    let (_dir, parent) = mailbox(Admission::Free);
    let mut helper = helper_of(parent.address(), "owed", Duration::ZERO);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, Then::Job);
    settled(&mut helper, false);
    assert!(matches!(next(&mut helper, false), Next::Ended));
    assert_eq!(address.home().cause(), Some(CancelCause::TimedOut));
    assert!(matches!(
        address.steer("too late".into(), None),
        Err(Refused::Ended)
    ));
    let close = address.0.journal.closed_at().unwrap();
    address.0.journal.assert_synced_through(close);
}

#[test]
fn a_parent_message_racing_expiry_is_taken_or_refused() {
    for _ in 0..8 {
        let (_dir, root) = mailbox(Admission::Free);
        let mut helper = helper_of(root.address(), "initial", Duration::ZERO);
        let address = helper.address().clone();
        let _task = take(&mut helper);
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            let posting = scope.spawn(|| {
                start.wait();
                root.address()
                    .message(&address, "racing", |_| rows("message"))
            });
            start.wait();
            let lent = match next(&mut helper, false) {
                Next::Take { hand, .. } => {
                    matches!(take_input(hand, Then::Nothing), (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\nracing\n[/EXARCH]"))
                }
                Next::Ended => false,
                _ => panic!("expected input or end"),
            };
            assert_eq!(lent, posting.join().unwrap().is_ok());
        });
    }
}
