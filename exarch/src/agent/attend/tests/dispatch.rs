use super::*;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::IdentityTransport;
use ral_core::fact::{ConnectionClosed, ConnectionFailure};
use ral_core::typecheck::builtins::{pure, thunk};
use std::sync::{Arc, OnceLock, Weak};

#[test]
fn a_host_panic_after_dispatch_quiesces_aborted_and_never_runs_later_calls() {
    let transport = Arc::new(OnceLock::<Weak<IdentityTransport>>::new());
    let slot = Arc::clone(&transport);
    let mut session = dressed_trunk(move |runtime| {
        let builtins: Arc<[BuiltinEntry]> = Arc::new([BuiltinEntry::new(
            "test-lose-before-report".into(),
            |_| thunk(pure(ral_core::ty::Ty::unit())),
            "test-only: make the post-run probe lose its engine.",
            BuiltinBody::Captured(Arc::new(move |_, _, _| {
                // Unwind in the host's replacement, not in the evaluator's catch.
                dress_next_shell(|_| panic!("replacement boot fault"));
                slot.get()
                    .unwrap()
                    .upgrade()
                    .unwrap()
                    .disconnect(Disconnect::Lost(ConnectionFailure::Closed(
                        ConnectionClosed::TransportDropped,
                    )));
                Ok(ral_core::Value::UNIT)
            })),
        )]);
        runtime.install_captured_builtins(&builtins);
    });
    transport
        .set(Arc::downgrade(session.engine().identity()))
        .unwrap();
    let dir = tmp("host-panic-partition");
    let write = |name| {
        format!(
            "to-string witnessed > {}",
            ral_core::syntax::quote_word(&ral_core::path::shown(dir.path().join(name)))
        )
    };
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![
                    ral_call("a", "return 41"),
                    ral_call(
                        "b",
                        &format!("{}\ntest-lose-before-report", write("witnessed-b")),
                    ),
                    ral_call("c", &write("must-not-run")),
                ]))
                .then(Reply::panicking()),
        ),
    );
    let (emit, _rx) = emitter(&session);
    let outcome = human_exchange(&mut session, "run a, b, c", &emit);
    assert!(
        matches!(outcome, AgentOutcome::Failed(ChildFailure::Panicked(ref text))
        if text == &format!("{WORKER_PANIC_PREFIX}replacement boot fault")),
        "{outcome:?}"
    );
    assert_eq!(dir.read("witnessed-b").unwrap(), b"witnessed");
    assert!(dir.stat("must-not-run").is_none());
    assert!(session.is_ready());
    assert!(session.handle().is_live());
}
