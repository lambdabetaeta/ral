use super::{BusReceiver, BusSender, MERGE_TEXT_CAP, Signal, channel};
use crate::record::{AgentId, AgentState, Cause, Transient};
use std::sync::mpsc::TryRecvError;

const ONE: AgentId = AgentId::new(1);
const TWO: AgentId = AgentId::new(2);

fn send(tx: &BusSender, agent: AgentId, transient: Transient) {
    tx.send_signal(Signal::Transient(agent, transient)).unwrap();
}

fn say(tx: &BusSender, agent: AgentId, text: &str) {
    send(tx, agent, Transient::Token(text.into()));
}

/// The next entry, which must be `agent`'s text.
fn said(rx: &BusReceiver, agent: AgentId) -> String {
    match rx.try_recv().expect("an entry") {
        Signal::Transient(id, Transient::Token(text)) if id == agent => text,
        _ => panic!("expected text of agent {agent}"),
    }
}

/// Only an unbroken run of one agent's text merges, in arrival order.
#[test]
fn a_token_run_merges_and_neither_another_agent_nor_a_lifecycle_event_is_crossed() {
    let (tx, rx) = channel();
    let born = crate::bus::Born::for_test("a", Some(AgentId::new(0)));
    tx.send_signal(Signal::Born(ONE, born)).unwrap();
    for n in 0..200 {
        say(&tx, ONE, &n.to_string());
    }
    let run: String = (0..200).map(|n| n.to_string()).collect();
    say(&tx, TWO, "b");
    say(&tx, ONE, "c");
    send(&tx, ONE, Transient::Boundary);
    say(&tx, ONE, "d");
    let reason = Cause::Ended;
    let failures = vec![];
    send(&tx, ONE, Transient::Died { reason, failures });
    assert!(matches!(rx.try_recv(), Ok(Signal::Born(ONE, _))));
    assert_eq!(said(&rx, ONE), run);
    assert_eq!(said(&rx, TWO), "b");
    assert_eq!(said(&rx, ONE), "c");
    assert!(matches!(
        rx.try_recv(),
        Ok(Signal::Transient(ONE, Transient::Boundary))
    ));
    assert_eq!(said(&rx, ONE), "d");
    assert!(matches!(
        rx.try_recv(),
        Ok(Signal::Transient(ONE, Transient::Died { .. }))
    ));
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

/// The newest tail is the part worth keeping, so elision takes the front.
#[test]
fn a_run_past_the_byte_cap_loses_its_front_and_leaves_one_marker() {
    let (tx, rx) = channel();
    say(&tx, ONE, &"a".repeat(MERGE_TEXT_CAP));
    say(&tx, ONE, &"b".repeat(100));
    let kept = "a".repeat(MERGE_TEXT_CAP - 100) + &"b".repeat(100);
    let [
        Signal::Transient(ONE, Transient::Token(text)),
        Signal::Transient(ONE, Transient::Elided { .. }),
    ] = &rx.drain_pending()[..]
    else {
        panic!("the capped text, then exactly one marker")
    };
    assert!(*text == kept, "exactly the oldest bytes go");
    say(&tx, ONE, "after");
    assert_eq!(said(&rx, ONE), "after");
}

/// A frontend that fell behind resumes at the state the agent is in.
#[test]
fn a_newer_state_replaces_the_older() {
    let (tx, rx) = channel();
    send(&tx, ONE, Transient::State(AgentState::AwaitingModel));
    send(&tx, ONE, Transient::State(AgentState::Evaluating));
    assert!(matches!(
        rx.try_recv(),
        Ok(Signal::Transient(
            ONE,
            Transient::State(AgentState::Evaluating)
        ))
    ));
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn dropping_the_receiver_releases_pending_signals_and_rejects_both_senders() {
    let (tx, rx) = channel();
    let weak = tx.downgrade();
    tx.send_signal(Signal::Transient(ONE, Transient::Token("pending".into())))
        .unwrap();
    drop(rx);
    let late = || Signal::Transient(ONE, Transient::Token("late".into()));
    for err in [
        tx.send_signal(late()).unwrap_err(),
        weak.send_signal(late()).unwrap_err(),
    ] {
        assert!(matches!(err.0, Signal::Transient(ONE, Transient::Token(text)) if text == "late"));
    }
    let q = tx.0.lock();
    assert!(q.items.is_empty());
    assert!(q.markers.is_empty());
    drop(q);
}

#[test]
fn a_weak_sender_owns_neither_a_sender_lease_nor_the_queue() {
    let (tx, rx) = channel();
    let weak = tx.downgrade();
    weak.send_signal(Signal::Transient(ONE, Transient::Boundary))
        .unwrap();
    drop(tx);
    assert!(
        weak.send_signal(Signal::Transient(ONE, Transient::Boundary))
            .is_err()
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(Signal::Transient(ONE, Transient::Boundary))
    ));
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Disconnected)));
    drop(rx);
    assert!(weak.0.upgrade().is_none());
}
