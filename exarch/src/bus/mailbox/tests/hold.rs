use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgentSpec, test_agent};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Long enough for a parked owner to poll past a hold several times.
const PARKED: Duration = Duration::from_millis(300);

#[test]
fn an_item_in_hand_bars_a_hold_and_a_hold_bars_the_next_item() {
    let fleet = Fleet::for_test();
    let mut agent = test_agent(&fleet, TestAgentSpec::new("main")).unwrap();
    agent.steer("first".into(), None).unwrap();
    let (_, exchange) = take_with(&mut agent.mailbox, Then::Job);
    assert!(
        fleet.barrier.try_hold().is_none(),
        "the owner holds a lease"
    );
    drop(exchange);
    settled(&mut agent.mailbox, false);
    let hold = fleet
        .barrier
        .try_hold()
        .expect("a resting owner holds no lease");
    agent.steer("second".into(), None).unwrap();
    std::thread::scope(|scope| {
        let (send, recv) = mpsc::channel();
        let mailbox = &mut agent.mailbox;
        let address = mailbox.address();
        scope.spawn(move || send.send(take(mailbox).0).unwrap());
        assert!(
            matches!(
                recv.recv_timeout(PARKED),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "a hold bars the next item"
        );
        assert!(!address.status().unwrap().waiting_for_input);
        drop(hold);
        assert!(matches!(
            recv.recv_timeout(WAIT).unwrap(),
            Input::Human { text, .. } if text == "second"
        ));
    });
    assert!(
        fleet.barrier.try_hold().is_none(),
        "the next item is in hand"
    );
}

#[test]
fn revoking_a_release_reports_the_gate_as_it_stood() {
    let fleet = Fleet::for_test();
    let mut root = test_agent(
        &fleet,
        TestAgentSpec {
            admission: Admission::Gated,
            ..TestAgentSpec::new("root")
        },
    )
    .unwrap();
    assert_eq!(root.revoke(), Some(Gate::Shut));
    assert!(root.release());
    assert_eq!(root.revoke(), Some(Gate::Revoked));
    assert_eq!(root.revoke(), Some(Gate::Shut));
    root.steer("job".into(), None).unwrap();
    assert!(root.release());
    let address = root.mailbox.address();
    let Next::Take { hand, exchange } = root.mailbox.next(QUIET) else {
        panic!("expected input")
    };
    assert_eq!(
        address.revoke(),
        Some(Gate::Busy),
        "the input in hand may yet open a job on the release"
    );
    assert!(fleet.barrier.try_hold().is_none(), "the input is in hand");
    let _input = take_input(hand, Then::Job);
    drop(exchange);
    settled(&mut root.mailbox, false);
    assert_eq!(root.revoke(), Some(Gate::Shut), "the job spent the release");
    root.end();
    assert_eq!(root.revoke(), None);
}

#[test]
fn only_an_input_in_hand_or_an_open_job_makes_a_gate_busy() {
    let fleet = Fleet::for_test();
    let mut root = test_agent(
        &fleet,
        TestAgentSpec {
            admission: Admission::Gated,
            ..TestAgentSpec::new("root")
        },
    )
    .unwrap();
    let address = root.mailbox.address();
    assert!(root.release());
    root.steer("declined".into(), None).unwrap();
    address.queue_join(AgentId::new(8));
    root.command(Command::Read(Read::Resources)).unwrap();
    let pending = address.queued_posts();
    let panic = catch_unwind(AssertUnwindSafe(|| {
        let Next::Take {
            hand: _hand,
            exchange: _exchange,
        } = root.mailbox.next(QUIET)
        else {
            panic!("expected input");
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
    assert_eq!(
        address.revoke(),
        Some(Gate::Revoked),
        "unwind kept the release"
    );
    assert!(root.release());
    let Next::Take { hand, exchange } = root.mailbox.next(QUIET) else {
        panic!("expected input")
    };
    assert_eq!(
        address.revoke(),
        Some(Gate::Busy),
        "an input in hand may open a job"
    );
    let _input = take_input(hand, Then::Nothing);
    drop(exchange);
    let Next::Hand(mut hand) = root.mailbox.next(QUIET) else {
        panic!("expected a join")
    };
    assert!(matches!(hand.front(), Some(Unit::Join(_))));
    assert!(fleet.barrier.try_hold().is_none(), "the join is in hand");
    assert_eq!(
        address.revoke(),
        Some(Gate::Revoked),
        "neither opened a job"
    );
    assert_eq!(hand.join().unwrap(), Some(AgentId::new(8)));
    drop(hand);
    assert!(root.release());
    let Next::Hand(hand) = root.mailbox.next(QUIET) else {
        panic!("expected a command")
    };
    assert!(matches!(hand.front(), Some(Unit::Command(..))));
    assert!(fleet.barrier.try_hold().is_none(), "the command is in hand");
    assert_eq!(
        address.revoke(),
        Some(Gate::Revoked),
        "a command opens no job"
    );
}
