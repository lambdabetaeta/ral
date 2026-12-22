use super::wakeups::park;
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn an_item_in_hand_bars_a_hold_and_a_hold_bars_the_next_item() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address().clone();
    let run = address.0.journal.run();
    let exchange = start(&mut mailbox);
    assert!(run.try_hold().is_none(), "the owner holds a lease");
    drop(exchange);
    settled(&mut mailbox, false);
    let hold = run.try_hold().expect("a resting owner holds no lease");
    address.steer("second".into(), None).unwrap();
    let woken = park(mailbox, true, |next| match next {
        Next::Take { hand, .. } => take_input(hand, Then::Nothing),
        _ => panic!("expected input"),
    });
    assert_eq!(address.queued(), ["second"], "a held item is not lent");
    address
        .inspect(|view| assert!(!view.waiting_for_input()))
        .unwrap();
    drop(hold);
    let (_mailbox, input) = woken();
    assert!(matches!(input, (Post { sender: Sender::Human { .. }, text }, _) if text == "second"));
    assert!(run.try_hold().is_none(), "the next item is in hand");
}

#[test]
fn a_cut_during_held_park_certification_refuses_the_first_lend() {
    let (_dir, journal, mut root) = journaled(Admission::Free, "seal-held-park");
    let address = root.address().clone();
    let run = address.0.journal.run().clone();
    let hold = run.try_hold().unwrap();
    let post = address.steer("not lent".into(), None).unwrap();
    let dirty = journal.commit(rows("dirty before park")).unwrap().number();
    let cutting = address.clone();
    let held = run.clone();
    journal.before_sync(move || {
        assert!(held.is_held());
        cutting
            .inspect(|view| {
                let desk = view.desk.expect("the owner is parked");
                assert!(!desk.lent.contains(&post));
            })
            .unwrap();
        cut(&cutting);
        drop(hold);
        Ok(())
    });
    let watchdog = address.clone();
    let _timeout = ral_core::process::arm_callback(WAIT, move || cut(&watchdog));
    let boundaries = journal.sync_count();
    assert!(matches!(next(&mut root, false), Next::Ended));
    assert!(!run.is_held());
    assert_eq!(address.queued_posts(), [post]);
    assert_eq!(journal.run().written().unwrap().commit, dirty);
    journal.assert_synced_through(dirty);
    assert_eq!(journal.sync_count(), boundaries + 1);
}

#[test]
fn revoking_a_release_reports_the_gate_as_it_stood() {
    let mut root = mailbox(Admission::Gated);
    let address = root.address().clone();
    assert_eq!(address.revoke(), Some(Gate::Shut));
    assert!(address.release());
    assert_eq!(address.revoke(), Some(Gate::Revoked));
    assert_eq!(address.revoke(), Some(Gate::Shut));
    address.steer("job".into(), None).unwrap();
    assert!(address.release());
    let Next::Take { hand, exchange } = next(&mut root, false) else {
        panic!("expected input")
    };
    assert_eq!(address.revoke(), Some(Gate::Busy));
    assert!(address.0.journal.run().try_hold().is_none());
    let _input = take_input(hand, Then::Job);
    drop(exchange);
    settled(&mut root, false);
    assert_eq!(
        address.revoke(),
        Some(Gate::Shut),
        "the job spent the release"
    );
    cut(&address);
    assert_eq!(address.revoke(), None);
}

#[test]
fn only_an_input_in_hand_or_an_open_job_makes_a_gate_busy() {
    let mut root = mailbox(Admission::Gated);
    let address = root.address().clone();
    assert!(address.release());
    address.steer("declined".into(), None).unwrap();
    address.queue_join(AgentId::new(8));
    address.command(Command::Read(Read::Resources)).unwrap();
    let pending = address.queued_posts();
    let Next::Hand(mut hand) = next(&mut root, false) else {
        panic!("expected a join")
    };
    assert!(matches!(hand.front(), Some(Unit::Join(_))));
    assert!(address.0.journal.run().try_hold().is_none());
    assert_eq!(address.revoke(), Some(Gate::Revoked));
    assert_eq!(hand.join().unwrap(), Some(AgentId::new(8)));
    drop(hand);
    assert!(address.release());
    let panic = catch_unwind(AssertUnwindSafe(|| {
        let Next::Take {
            hand: _hand,
            exchange: _exchange,
        } = next(&mut root, false)
        else {
            panic!("expected input")
        };
        assert_eq!(address.revoke(), Some(Gate::Busy));
        panic!("unwind the gated input");
    }))
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"unwind the gated input")
    );
    assert_eq!(address.queued_posts(), pending);
    assert_eq!(address.revoke(), Some(Gate::Revoked));
    assert!(address.release());
    let Next::Take { hand, exchange } = next(&mut root, false) else {
        panic!("expected input")
    };
    assert_eq!(address.revoke(), Some(Gate::Busy));
    let _input = take_input(hand, Then::Nothing);
    drop(exchange);
    let Next::Hand(hand) = next(&mut root, false) else {
        panic!("expected a command")
    };
    assert!(matches!(hand.front(), Some(Unit::Command(..))));
    assert_eq!(address.revoke(), Some(Gate::Revoked));
    drop(hand);
    assert!(address.release());
    let Next::Hand(hand) = next(&mut root, false) else {
        panic!("expected a command")
    };
    assert!(matches!(hand.front(), Some(Unit::Command(..))));
    assert_eq!(address.revoke(), Some(Gate::Revoked));
}

#[test]
fn a_hold_is_granted_only_while_no_lease_is_out_and_shuts_out_leases() {
    let mut root = mailbox(Admission::Free);
    let run = root.address().0.journal.run().clone();
    let exchange = start(&mut root);
    assert!(run.try_hold().is_none());
    drop(exchange);
    settled(&mut root, false);
    let hold = run.try_hold().expect("no lease is out");
    assert!(run.is_held());
    assert!(run.try_hold().is_none());
    drop(hold);
    assert!(!run.is_held());
    let _exchange = start(&mut root);
}
