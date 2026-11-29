use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgentSpec, test_agent};

/// Long enough for a parked owner to poll past a hold several times.
const PARKED: Duration = Duration::from_millis(300);

#[test]
fn an_item_in_hand_bars_a_hold_and_a_hold_bars_the_next_item() {
    let fleet = Fleet::for_test();
    let agent = test_agent(&fleet, TestAgentSpec::new("main")).unwrap();
    agent.steer("first".into(), None).unwrap();
    let (_, exchange) = take(&agent.mailbox);
    assert!(
        fleet.barrier.try_hold().is_none(),
        "the owner holds a lease"
    );
    assert!(agent.mailbox.begin());
    drop(exchange);
    settled(&agent.mailbox, false);
    let hold = fleet
        .barrier
        .try_hold()
        .expect("a resting owner holds no lease");
    agent.steer("second".into(), None).unwrap();
    std::thread::scope(|scope| {
        let (send, recv) = mpsc::channel();
        let mailbox = &agent.mailbox;
        scope.spawn(move || send.send(mailbox.next(QUIET)).unwrap());
        assert!(
            matches!(
                recv.recv_timeout(PARKED),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "a hold bars the next item"
        );
        assert!(!agent.status().unwrap().waiting_for_input);
        drop(hold);
        assert!(matches!(
            recv.recv_timeout(WAIT).unwrap(),
            Next::Take { input: Input::Human { text, .. }, .. } if text == "second"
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
    let root = test_agent(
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
    let (_, exchange) = take(&root.mailbox);
    assert_eq!(
        root.revoke(),
        Some(Gate::Busy),
        "the input in hand may yet open a job on the release"
    );
    assert!(root.mailbox.begin());
    drop(exchange);
    settled(&root.mailbox, false);
    assert_eq!(root.revoke(), Some(Gate::Shut), "the job spent the release");
    root.end();
    assert_eq!(root.revoke(), None);
}

#[test]
fn only_an_input_in_hand_or_an_open_job_makes_a_gate_busy() {
    let fleet = Fleet::for_test();
    let root = test_agent(
        &fleet,
        TestAgentSpec {
            admission: Admission::Gated,
            ..TestAgentSpec::new("root")
        },
    )
    .unwrap();
    let address = root.mailbox.address();
    assert!(root.release());
    root.steer("dropped".into(), None).unwrap();
    address.gone(AgentId::new(8));
    root.command(Command::Read(Read::Resources)).unwrap();
    let (_, exchange) = take(&root.mailbox);
    assert_eq!(
        root.revoke(),
        Some(Gate::Busy),
        "an input in hand may open a job"
    );
    drop(exchange);
    assert!(matches!(root.mailbox.next(QUIET), Next::Gone(_)));
    assert!(fleet.barrier.try_hold().is_none(), "the gone is in hand");
    assert_eq!(root.revoke(), Some(Gate::Revoked), "neither opened a job");
    assert!(root.release());
    assert!(matches!(root.mailbox.next(QUIET), Next::Command(_)));
    assert!(fleet.barrier.try_hold().is_none(), "the command is in hand");
    assert_eq!(root.revoke(), Some(Gate::Revoked), "a command opens no job");
}
