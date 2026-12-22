//! Call-boundary bookkeeping and panic recovery.

use super::*;
use crate::agent::Prompt;
use crate::agent::outcome::Outcome;
use crate::agent::testkit::*;
use crate::bus::Uncommitted;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Record, Transcript, Voice};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::process::SessionScope;
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use ral_core::{Shell, Value};
use std::borrow::Cow;

mod arms;

fn builtin_panic_now(_args: &[Value], _mooring: &Mooring, _shell: &mut Shell) -> Settled<Value> {
    panic!("a4 test: deliberate mid-eval panic");
}

fn scheme_panic_now(_: &mut Binders) -> Ty {
    thunk(pure(Ty::unit()))
}

static PANIC_BUILTINS_ARR: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("a4-panic-now"),
    scheme_panic_now,
    "test-only: panic the evaluator mid-eval.",
    BuiltinBody::Static(builtin_panic_now),
)];
static PANIC_BUILTINS: &[BuiltinEntry] = &PANIC_BUILTINS_ARR;

#[test]
fn dispatch_certifies_the_tool_call_and_refuses_on_sync_failure() {
    let mut session = Agent::for_test("system").unwrap();
    let dir = ral_core::own::OwnDir::for_test("dispatch-certification").unwrap();
    let calls = ["certified", "uncertified"].map(|id| {
        let effect = dir.path().join(id);
        ral_call(
            id,
            &format!(
                "to-string dispatched > {}",
                ral_core::syntax::quote_word(&ral_core::path::shown(&effect))
            ),
        )
    });
    open_tool_batch(&mut session, calls.to_vec());
    let [certified, uncertified] = calls;
    let feed = observe(&session);
    let rx = feed.rx();
    let dispatch = |session: &mut Agent, call: crate::provider::ToolCall| {
        crate::agent::tools::dispatch(session, &SessionScope::default().child(), call)
    };
    let recorder = session.seam();
    let before = recorder.sync_count();
    let observing = ral_core::own::OwnDir::clone(&dir);
    recorder.before_sync(move || {
        assert!(
            observing.stat("certified").is_none(),
            "tool dispatched before certification"
        );
        Ok(())
    });
    dispatch(&mut session, certified).unwrap();
    let recorder = session.seam();
    assert_eq!(recorder.sync_count() - before, 1, "S2, not completion");
    let dispatched = recorder
        .reader()
        .since(None, 0, None)
        .unwrap()
        .1
        .find_map(|slice| {
            let (_, commit) = slice.unwrap();
            let commit = commit?;
            commit.records().iter().find_map(|record| {
                matches!(record.value(), Record::Transcript(Transcript::ToolDispatched { id }) if id == "certified")
                    .then(|| record.locus().seq().commit())
            })
        })
        .expect("the tool dispatch was committed");
    recorder.assert_synced_through(dispatched);
    assert_eq!(dir.read("certified").unwrap(), b"dispatched");
    let observing = ral_core::own::OwnDir::clone(&dir);
    recorder.before_sync(move || {
        assert!(
            observing.stat("uncertified").is_none(),
            "tool dispatched before failed certification"
        );
        Err(std::io::Error::other("dispatch sync failed"))
    });
    let result = dispatch(&mut session, uncertified);
    assert_eq!(session.seam().sync_count() - before, 2, "one failed S2");
    assert!(matches!(
        result,
        Err(Uncommitted::Unavailable(ref failure)) if failure.to_string().contains("dispatch sync failed")
    ));
    assert!(
        dir.stat("uncertified").is_none(),
        "failed certification must not enter the shell"
    );
    assert_eq!(
        rx.drain_pending()
            .into_iter()
            .filter(|signal| matches!(
                signal,
                crate::bus::Signal::Transient(_, Transient::State(AgentState::Evaluating))
            ))
            .count(),
        1,
        "only the certified call entered evaluation"
    );
    let context = session.body.log.context();
    assert_eq!(context.pending_calls().collect::<Vec<_>>(), ["uncertified"]);
    assert!(context.in_flight().is_some(), "the dispatch line survived");
}

#[test]
fn a_cut_during_dispatch_certification_does_not_admit_the_shell_effect() {
    use crate::bus::commits_after;
    use crate::record::{Cause, Unavailable};

    let mut session = Agent::for_test("system").unwrap();
    let dir = ral_core::own::OwnDir::for_test("sealed-dispatch").unwrap();
    let effect = ral_core::path::shown(dir.path().join("effect"));
    let call = ral_call(
        "cut-dispatch",
        &format!(
            "to-string dispatched > {}",
            ral_core::syntax::quote_word(&effect)
        ),
    );
    open_tool_batch(&mut session, vec![call.clone()]);
    let seam = session.seam().clone();
    let registry = session.fleet.registry.clone();
    let root = session.id();
    seam.before_sync(move || {
        registry.exit_root(root, Cause::Cancelled);
        Ok(())
    });
    assert!(matches!(
        crate::agent::tools::dispatch(&mut session, &SessionScope::default().child(), call),
        Err(Uncommitted::Unavailable(Unavailable::Ended))
    ));
    let dispatch = commits_after(&seam, None).pop().unwrap();
    assert!(dispatch.values().iter().any(|row| matches!(row,
        Record::Transcript(Transcript::ToolDispatched { id }) if id == "cut-dispatch"
    )));
    seam.assert_synced_through(dispatch.number());
    assert!(dir.stat("effect").is_none());
}

#[test]
fn let_bound_context_read_does_not_echo_the_transcript() {
    let mut session = Agent::for_test("system").unwrap();
    {
        let log = &mut session.body.log;
        log.append_user(
            "material that must stay bound".into(),
            None,
            Voice::Human,
            None,
        )
        .unwrap();
        log.append_assistant(
            genai::chat::ChatMessage::assistant("the answer stays in the binding"),
            None,
        )
        .unwrap();
    }
    let result = session
        .ral(
            &SessionScope::default().child(),
            "let ctx = exarch-transcript `read [turns: [1, 2]]",
            5,
        )
        .text;
    assert!(
        !result.contains("material that must stay bound")
            && !result.contains("the answer stays in the binding"),
        "a let-bound read must not echo its value: {result}"
    );
    assert!(
        result.ends_with("\nTURN: 2"),
        "every tool result closes with its turn: {result}"
    );
}

#[test]
fn worker_panic_preserves_completed_bindings_and_clean_context() {
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(PANIC_BUILTINS));
    let baseline_grant_layers = shown_grant_layers(&session);
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call("c1", "let a4_x = 7")]))
                .then(Reply::tool_calls(vec![ral_call("c2", "a4-panic-now")]))
                .then(Reply::text("recovered")),
        ),
    );
    let outcome = session.deliberate_with_prompt(
        &session.mailbox.home().child(),
        Prompt::human("compute then crash".into()),
    );
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(
        shown_grant_layers(&session),
        baseline_grant_layers,
        "the panicking call's grant frame must not leak into the next run"
    );
    assert!(
        scope_has(&mut session, "a4_x"),
        "a completed binding survives a later panic"
    );
    assert!(session.is_ready());
    let provider = scripted("test-model", Script::new().then(Reply::text("ok")));
    set_provider(&mut session, provider);
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("continue".into()),
    );
    assert!(
        matches!(outcome, Ok(Outcome::Complete)),
        "healed shell: {outcome:?}"
    );
}

#[test]
fn large_binding_install_warns_on_its_own_run_stderr() {
    let mut session = dressed_trunk_over(
        |_| {},
        |shell| {
            shell.arm_binding_lease(ral_core::shell::runtime::BindingLease {
                idle_calls: 1_000_000,
                large_binding_bytes: 8,
            });
        },
    );
    let result = session
        .ral(
            &SessionScope::default().child(),
            "let large_binding_x = 'well over eight bytes long'",
            5,
        )
        .text;
    assert_eq!(result.matches("large binding `large_binding_x`").count(), 1);
    let result2 = session
        .ral(&SessionScope::default().child(), "return 1", 5)
        .text;
    assert!(!result2.contains("large binding"));
}

#[cfg(unix)]
#[test]
fn a_non_zero_exit_carries_the_audit_of_what_already_stands() {
    let mut session = trunk(true);
    session.seed("answer me".into());
    let _exchange = session.take_exchange().expect("the root takes its seed");
    let result = session
        .ral(
            &SessionScope::default().child(),
            "exarch-agents `reply 'the work stands'\n/bin/sh -c 'exit 3'",
            10,
        )
        .text;
    assert!(result.contains("EXIT: 3"), "{result}");
    let (remedy, audit) = (
        result.find("recovery: this non-zero exit raised"),
        result.find("audit: this call had already staged your reply"),
    );
    assert!(audit.is_some(), "a committed act must be audited: {result}");
    assert!(remedy < audit, "the audit comes last: {result}");
}

#[cfg(unix)]
#[test]
fn the_wall_names_the_workers_that_survived_it() {
    let mut session = Agent::for_test("system").unwrap();
    let result = session
        .ral(
            &SessionScope::default().child(),
            "let sleeper = spawn \"sleeper\" { /bin/sleep 20 }\n/bin/sleep 20",
            2,
        )
        .text;
    assert!(result.contains("EXIT: 124"), "{result}");
    assert!(
        result.contains("(sleeper)"),
        "the surviving worker is named: {result}"
    );
}

#[test]
fn panic_after_prune_does_not_resurrect_binding() {
    let mut session = dressed_trunk_over(
        |runtime| runtime.install_builtins(PANIC_BUILTINS),
        |shell| {
            shell.arm_binding_lease(ral_core::shell::runtime::BindingLease {
                idle_calls: 2,
                large_binding_bytes: u64::MAX,
            });
        },
    );
    for command in ["let panic_prune_x = 1", "let _spin1 = 0", "let _spin2 = 0"] {
        session.ral(&SessionScope::default().child(), command, 5);
    }
    assert!(!scope_has(&mut session, "panic_prune_x"));
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "c3",
                    "let survives_y = 9",
                )]))
                .then(Reply::tool_calls(vec![ral_call("c4", "a4-panic-now")]))
                .then(Reply::text("recovered")),
        ),
    );
    let outcome = session.deliberate_with_prompt(
        &session.mailbox.home().child(),
        Prompt::human("compute then crash".into()),
    );
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert!(scope_has(&mut session, "survives_y"));
    assert!(!scope_has(&mut session, "panic_prune_x"));
}

#[test]
fn boot_names_survive_past_the_idle_bound() {
    let mut session = Agent::for_test("system").unwrap();
    let boot_name = session
        .engine()
        .read(|t| t.completion_names())
        .unwrap()
        .bindings
        .into_iter()
        .next()
        .expect("boot seeds at least one binding");
    for _ in 0..(shell_eval::BINDING_IDLE_CALLS + 5) {
        session.ral(&SessionScope::default().child(), "let _boot_spin = 0", 5);
    }
    assert!(
        scope_has(&mut session, &boot_name),
        "baseline bindings never age out"
    );
}

#[test]
fn pre_dispatch_disconnect_answers_replaced_before_run_without_partial_effects() {
    let mut session = Agent::for_test("system").unwrap();
    session
        .engine()
        .transport()
        .disconnect(ral_core::carrier::Disconnect::Lost(
            ral_core::fact::ConnectionFailure::Closed(
                ral_core::fact::ConnectionClosed::TransportDropped,
            ),
        ));

    let evaluated = session.ral(&SessionScope::default().child(), "$[1 + 1]", 5);
    let text = &evaluated.text;
    assert!(evaluated.failed && text.contains("did not run"), "{text}");
    assert!(!text.contains("Partial effects"), "{text}");
    assert_eq!((session.generation(), session.losses), (1, 1));
}

#[test]
fn post_ran_worker_probe_disconnect_preserves_output_and_appends_replacement_notice() {
    use ral_core::carrier::{Disconnect, IdentityTransport, Transport as _};
    use std::sync::{Arc, Mutex};

    let engine: Arc<Mutex<Option<Arc<IdentityTransport>>>> = Arc::default();
    let disconnects = Arc::clone(&engine);
    let builtins: Arc<[BuiltinEntry]> = Arc::new([BuiltinEntry::new(
        Cow::Borrowed("test-disconnect-after-value"),
        |_| thunk(pure(Ty::string())),
        "test-only: disconnect the engine, then return a value.",
        BuiltinBody::Captured(Arc::new(move |_, _, _| {
            let transport = disconnects.lock().unwrap().take();
            if let Some(transport) = transport {
                transport.disconnect(Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(
                    ral_core::fact::ConnectionClosed::TransportDropped,
                )));
            }
            Ok(Value::string("preserved-ran-value"))
        })),
    )]);
    let mut session = dressed_trunk(move |runtime| runtime.install_captured_builtins(&builtins));
    *engine.lock().unwrap() = Some(Arc::clone(session.engine().identity()));

    let evaluated = session.ral(
        &SessionScope::default().child(),
        "test-disconnect-after-value",
        5,
    );
    let text = &evaluated.text;
    assert!(!evaluated.failed, "{text}");
    assert!(text.contains("VALUE:\npreserved-ran-value"), "{text}");
    assert!(text.contains("lost between commands"), "{text}");
    assert_eq!((session.generation(), session.losses), (1, 1));
}
