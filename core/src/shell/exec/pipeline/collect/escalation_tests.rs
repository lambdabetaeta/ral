//! A cause that rises while a teardown waits out its grace.

use super::*;
use crate::process::{Launch, Placement, SessionScope};
use crate::test_helper::eventually;
use std::path::Path;

const PATIENCE: Duration = Duration::from_secs(5);

/// The signals logged to `hits`, in order.
fn heard(hits: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(hits).unwrap_or_default();
    log.lines().map(str::to_owned).collect()
}

/// Tear down an external that outlives SIGINT and SIGTERM for `first`, raising
/// `then` once it has heard the first signal; the signals it heard.
fn escalated(first: CancelCause, then: CancelCause) -> Vec<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let (hits, ready) = (dir.path().join("hits"), dir.path().join("ready"));
    let mut launch = Launch::new("/bin/sh");
    launch
        .arg("-c")
        .arg(
            "trap 'echo INT >> \"$1\"' INT; trap 'echo TERM >> \"$1\"' TERM; \
             : > \"$2\"; while :; do sleep 0.02; done",
        )
        .arg("sh")
        .arg(&hits)
        .arg(&ready);
    let spawned = launch
        .spawn(Placement::NewSession, &SessionScope::default().child())
        .expect("spawn trapper");
    eventually(PATIENCE, || ready.exists().then_some(())).expect("the traps are set");

    let scope = SessionScope::default().child();
    let (tx, rx) = std::sync::mpsc::channel();
    let slot = Slot { ix: 0, tx };
    let started = Started {
        shown: "sh".into(),
        spawned,
        denial_pids: None,
        drains: Drains::default(),
    };
    let (stage, _terminal) = started.register(&slot, None, None);
    let owned = GroupHandle::led_by(Arc::clone(&stage.watch));
    let mut state = CollectState::new(
        rx,
        Group::Owns,
        Some(owned),
        TerminalGuard::default(),
        Scope::clone(&scope),
        Duration::ZERO,
        Instant::now(),
    );
    state.push(StageHandle::new(StageKind::External(stage), None, slot));

    std::thread::scope(|threads| {
        threads.spawn(|| {
            eventually(PATIENCE, || (!heard(&hits).is_empty()).then_some(()));
            scope.cancel(then);
        });
        state.cancel_all(first);
    });
    assert_eq!(state.teardown, Some(then));
    heard(&hits)
}

#[test]
fn a_stronger_cause_sends_its_own_signal_once() {
    assert_eq!(
        escalated(CancelCause::Interrupted, CancelCause::Terminated),
        ["INT", "TERM"]
    );
}

#[test]
fn a_stronger_cause_with_the_same_signal_sends_none() {
    for then in [CancelCause::TimedOut, CancelCause::Terminated] {
        assert_eq!(
            escalated(CancelCause::Cancelled, then),
            ["TERM"],
            "{then:?}"
        );
    }
}
