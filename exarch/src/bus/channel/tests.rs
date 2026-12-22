use super::{MERGE_TEXT_CAP, Signal, channel};
use crate::record::{AgentId, Decision, Transient};
use ral_core::protocol::RecordedGrants;
use std::sync::mpsc::TryRecvError;

const ONE: AgentId = AgentId::new(1);

#[test]
fn bus_queue_token_flood_coalesces_to_one_entry_in_order() {
    let (tx, rx) = channel();
    for i in 0..200 {
        tx.send_signal(Signal::Transient(
            AgentId::new(1),
            Transient::Token(i.to_string()),
        ))
        .unwrap();
    }
    assert_eq!(
        rx.depth(),
        1,
        "an uninterrupted same-agent token run merges into one entry"
    );
    let expected: String = (0..200).map(|i| i.to_string()).collect();
    match rx.try_recv().expect("the merged entry") {
        Signal::Transient(ONE, Transient::Token(text)) => {
            assert_eq!(text, expected, "concatenation keeps arrival order");
        }
        _ => panic!("expected a merged Token entry"),
    }
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

/// The newest tail is the part worth keeping, so elision takes the front.
#[test]
fn bus_queue_flood_past_the_byte_cap_yields_one_overflow_marker() {
    let (tx, rx) = channel();
    let first = "a".repeat(MERGE_TEXT_CAP);
    tx.send_signal(Signal::Transient(AgentId::new(1), Transient::Token(first)))
        .unwrap();
    let overflow = "b".repeat(100);
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token(overflow.clone()),
    ))
    .unwrap();

    match rx.try_recv().expect("the merged, capped entry") {
        Signal::Transient(ONE, Transient::Token(text)) => {
            assert_eq!(
                text.len(),
                MERGE_TEXT_CAP,
                "elision holds the entry at the cap"
            );
            assert!(text.ends_with(&overflow), "the newest tail survives");
            assert!(
                text.starts_with(&"a".repeat(MERGE_TEXT_CAP - 100)),
                "exactly the 100 oldest bytes were elided from the front, no more"
            );
        }
        _ => panic!("expected the merged Token entry"),
    }

    match rx.try_recv().expect("exactly one overflow marker") {
        Signal::Transient(ONE, Transient::Elided { .. }) => {}
        _ => panic!("expected a Transient::Elided overflow marker"),
    }
    assert!(
        matches!(rx.try_recv(), Err(TryRecvError::Empty)),
        "exactly one marker, nothing else"
    );
}

/// Two floods either side of a reserved signal stay two entries rather
/// than merging through it, which is what keeps ordering intact.
#[test]
fn bus_queue_lifecycle_events_survive_a_flood_uncrossed() {
    let (tx, rx) = channel();
    tx.send_signal(Signal::Born(
        AgentId::new(1),
        crate::bus::Born::for_test("a", Some(AgentId::new(0))),
    ))
    .unwrap();
    for _ in 0..50 {
        tx.send_signal(Signal::Transient(
            AgentId::new(1),
            Transient::Token("x".into()),
        ))
        .unwrap();
    }
    tx.send_signal(Signal::Transient(AgentId::new(1), Transient::Boundary))
        .unwrap();
    for _ in 0..50 {
        tx.send_signal(Signal::Transient(
            AgentId::new(1),
            Transient::Token("y".into()),
        ))
        .unwrap();
    }
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Died {
            reason: crate::record::Cause::Ended,
            failures: vec![],
        },
    ))
    .unwrap();

    assert_eq!(
        rx.depth(),
        5,
        "Born, one merged run, Boundary, one merged run, Died: five entries"
    );
    assert!(matches!(rx.try_recv().unwrap(), Signal::Born(ONE, _)));
    match rx.try_recv().unwrap() {
        Signal::Transient(ONE, Transient::Token(t)) => assert_eq!(t, "x".repeat(50)),
        _ => panic!("expected the pre-Boundary merged run"),
    }
    assert!(matches!(
        rx.try_recv().unwrap(),
        Signal::Transient(ONE, Transient::Boundary)
    ));
    match rx.try_recv().unwrap() {
        Signal::Transient(ONE, Transient::Token(t)) => assert_eq!(t, "y".repeat(50)),
        _ => panic!("expected the post-Boundary merged run"),
    }
    assert!(matches!(
        rx.try_recv().unwrap(),
        Signal::Transient(ONE, Transient::Died { .. })
    ));
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

/// A `State` is superseded by the next one, so the merge rule replaces it
/// in place rather than growing the entry: a frontend that fell behind
/// resumes at the state the agent is in, not the one it was leaving.
#[test]
fn bus_queue_newer_state_replaces_older() {
    let (tx, rx) = channel();
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::State(crate::record::AgentState::AwaitingModel),
    ))
    .unwrap();
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::State(crate::record::AgentState::Evicting),
    ))
    .unwrap();
    assert_eq!(
        rx.depth(),
        1,
        "a same-agent State run replaces in place rather than growing"
    );
    match rx.try_recv().unwrap() {
        Signal::Transient(ONE, Transient::State(s)) => assert_eq!(
            s,
            crate::record::AgentState::Evicting,
            "the newer state replaced the older"
        ),
        _ => panic!("expected State"),
    }
}

/// The merge rule keys on agent id as well as class.
#[test]
fn bus_queue_never_merges_across_agents() {
    let (tx, rx) = channel();
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token("a".into()),
    ))
    .unwrap();
    tx.send_signal(Signal::Transient(
        AgentId::new(2),
        Transient::Token("b".into()),
    ))
    .unwrap();
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token("c".into()),
    ))
    .unwrap();
    assert_eq!(
        rx.depth(),
        3,
        "an interleaving agent id never merges into another agent's tail entry"
    );
    for (want_id, want_text) in [
        (AgentId::new(1), "a"),
        (AgentId::new(2), "b"),
        (AgentId::new(1), "c"),
    ] {
        match rx.try_recv().expect("three separate entries") {
            Signal::Transient(id, Transient::Token(t)) => {
                assert_eq!(id, want_id);
                assert_eq!(t, want_text);
            }
            _ => panic!("expected Token"),
        }
    }
}

#[test]
fn bus_queue_bytes_tracks_resident_merged_text() {
    let (tx, rx) = channel();
    assert_eq!(rx.bytes(), 0);
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token("abc".into()),
    ))
    .unwrap();
    assert_eq!(rx.bytes(), 3);
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token("de".into()),
    ))
    .unwrap();
    assert_eq!(rx.bytes(), 5, "the merge grows the byte figure");
    let _ = rx.try_recv().unwrap();
    assert_eq!(rx.bytes(), 0, "draining the entry frees its bytes");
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
    assert_eq!(q.bytes, 0);
}

#[test]
fn closing_the_receiver_drops_pending_births_outside_the_queue_lock() {
    use crate::bus::{Born, FleetBus, Run};
    use crate::provider::Selected;
    use crate::record::Started;
    use ral_core::{own::OwnDir, process::SessionScope};
    use std::sync::{Arc, Weak};

    struct Probe(Weak<super::BusShared>);

    impl Drop for Probe {
        fn drop(&mut self) {
            let shared = self.0.upgrade().expect("the sender still owns the queue");
            assert!(
                shared
                    .state
                    .try_lock()
                    .expect("births drop outside the queue lock")
                    .closed
            );
        }
    }

    let (tx, rx) = channel();
    let dir = OwnDir::for_test("channel-drop").unwrap();
    let scope = SessionScope::default();
    let (publisher, _feed) = FleetBus::session();
    let (run, _) = Run::found(
        &dir,
        &scope,
        publisher,
        Decision::Found {
            started: Started {
                name: "main".into(),
                selected: Selected::for_test("test"),
                grants: RecordedGrants::default(),
            },
            resumable: false,
            system: String::new(),
        },
    )
    .unwrap();
    // The run drops its sync hook, and the probe with it, when the birth does.
    let probe = Probe(Arc::downgrade(&tx.0));
    run.emitter(AgentId::new(0)).before_sync(move || {
        let _ = &probe;
        Ok(())
    });
    tx.send_signal(Signal::Born(
        ONE,
        Born {
            reader: run.emitter(AgentId::new(0)).reader(),
            ..Born::for_test("main", None)
        },
    ))
    .unwrap();
    drop(run);
    drop(rx);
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

#[test]
fn drain_pending_includes_generated_overflow_markers_and_leaves_a_finite_snapshot() {
    let (tx, rx) = channel();
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token("x".repeat(MERGE_TEXT_CAP)),
    ))
    .unwrap();
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Token("x".into()),
    ))
    .unwrap();
    let snapshot = rx.drain_pending();
    assert!(matches!(
        snapshot.as_slice(),
        [
            Signal::Transient(_, Transient::Token(_)),
            Signal::Transient(_, Transient::Elided { .. })
        ]
    ));
    assert_eq!(rx.depth(), 0);
    tx.send_signal(Signal::Transient(
        AgentId::new(1),
        Transient::Died {
            reason: crate::record::Cause::Ended,
            failures: vec![],
        },
    ))
    .unwrap();
    assert!(
        matches!(rx.try_recv().unwrap(), Signal::Transient(_, Transient::Died { reason: crate::record::Cause::Ended, failures }) if failures.is_empty())
    );
}
