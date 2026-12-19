use super::*;
use crate::record::{BlockId, Commit};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::IdentityTransport;
use ral_core::fact::ConnectionClosed;
use ral_core::typecheck::builtins::{pure, thunk};
use std::sync::{Arc, OnceLock, Weak};

#[test]
fn live_host_panic_preserves_the_answered_prefix_and_repairs_only_the_pending_suffix() {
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
                    .disconnect(Disconnect::Closed(ConnectionClosed::TransportDropped));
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
    let (emit, rx) = emitter(&session);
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

    let commits: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|signal| match signal {
            Signal::Commit(_, commit) => Some(commit),
            _ => None,
        })
        .collect();
    let lines = || commits.iter().map(Commit::records);
    let dispatched: Vec<_> = lines()
        .filter_map(|line| match line.first.value() {
            Record::Transcript(Transcript::ToolDispatched { id }) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(dispatched, ["a", "b"]);
    let b_call = lines()
        .find_map(|line| match (line.first.value(), line.rest.as_slice()) {
            (Record::Transcript(Transcript::ToolDispatched { id }), [shown]) if id == "b" => {
                Some(BlockId::new(shown.locus().seq()))
            }
            _ => None,
        })
        .unwrap();
    let answers: Vec<_> = lines()
        .filter_map(|line| match line.first.value() {
            Record::Transcript(Transcript::ToolResult(result)) => {
                Some((result, line.rest.as_slice()))
            }
            _ => None,
        })
        .collect();
    let [(a, [completed]), (b, [interrupted, c])] = answers.as_slice() else {
        panic!("one completion and one repair line, got {answers:?}");
    };
    assert_eq!(a.id, "a");
    assert!(a.content.contains("VALUE:\n41\n"), "{a:?}");
    assert!(
        matches!(completed.value(), Record::Display(Display::Verdict { verdict, .. }) if !verdict.failed)
    );
    assert_eq!(b.id, "b");
    assert!(
        b.content
            .starts_with("[EXARCH // the deliberation faulted after this call was dispatched"),
        "{b:?}"
    );
    assert!(b.content.contains("witnessed-b:"), "{b:?}");
    assert!(
        matches!(interrupted.value(), Record::Display(Display::Verdict { call, verdict }) if *call == b_call && verdict.failed)
    );
    assert!(
        matches!(c.value(), Record::Transcript(Transcript::ToolResult(r))
        if r.id == "c" && r.content == "[EXARCH // No result: the deliberation ended before this call ran.]")
    );

    let sessions = session.run_dir().dir("sessions").unwrap();
    let (replayed, _) = crate::record::context::resume(&sessions, session.id()).unwrap();
    assert!(replayed.is_ready());
    assert_eq!(
        replayed.context_survey(),
        session.body.log.context().context_survey()
    );
    assert_eq!(
        serde_json::to_value(replayed.rendered()).unwrap(),
        serde_json::to_value(session.rendered_messages()).unwrap()
    );
}
