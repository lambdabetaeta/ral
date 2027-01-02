//! Call-boundary bookkeeping and panic recovery.

use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::*;
use crate::exarchate::Uncommitted;
use crate::provider::ProviderSource;
use crate::provider::scripted::Script;
use crate::record::{Control, Record, Transcript, ViewEvent};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::process::{CancelCause, SessionScope};
use std::borrow::Cow;
use std::time::Duration;

static PANIC_BUILTINS: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("test-panic-now"),
    scheme_test_clear_block_forever,
    "test-only: panic the evaluator mid-eval.",
    BuiltinBody::Static(|_, _, _| panic!("a deliberate mid-eval panic")),
)];

fn run(session: &mut Agent, cmd: &str) -> Evaluated {
    session.ral(&SessionScope::default().child(), cmd, 10)
}

fn exit_line(text: &str) -> Option<&str> {
    text.lines().find(|line| line.starts_with("EXIT: "))
}

/// A call that writes `effect` once it runs.
fn writing(id: &str, effect: &std::path::Path) -> crate::provider::ToolCall {
    let effect = ral_core::path::shown(effect);
    let effect = ral_core::syntax::quote_word(&effect);
    ral_call(id, &format!("to-string dispatched > {effect}"))
}

fn dispatch(session: &mut Agent, call: crate::provider::ToolCall) -> Result<bool, Uncommitted> {
    crate::agent::tools::dispatch(session, &SessionScope::default().child(), call)
}

/// No call runs before the line that dispatches it is synced, nor at all when
/// that sync fails.
#[test]
fn dispatch_certifies_the_tool_call_and_refuses_on_sync_failure() {
    let mut session = Agent::for_test("system").unwrap();
    let dir = tmp("dispatch-certification");
    let [certified, uncertified] =
        ["certified", "uncertified"].map(|id| writing(id, &dir.path().join(id)));
    open_tool_batch(&mut session, vec![certified.clone(), uncertified.clone()]);
    let (exarchate, id) = (session.fleet.exarchate.clone(), session.id());
    let recorder = session.emitter().clone();
    let before = recorder.sync_count();
    let sync_then = |name: &'static str, result: std::io::Result<()>| {
        let observing = ral_core::own::OwnDir::clone(&dir);
        recorder.before_sync(move || {
            assert!(observing.stat(name).is_none(), "{name} ran before its sync");
            result
        });
    };
    sync_then("certified", Ok(()));
    dispatch(&mut session, certified).unwrap();
    assert_eq!(recorder.sync_count() - before, 1, "not its completion");
    let commits = crate::exarchate::commits(&recorder);
    let line = commits.iter().find(|commit| {
        let dispatched = |r: &&Record| matches!(r, Record::Transcript(Transcript::ToolDispatched { id }) if id == "certified");
        commit.values().iter().any(dispatched)
    });
    recorder.assert_synced_through(line.expect("the dispatch is committed").number());
    assert_eq!(dir.read("certified").unwrap(), b"dispatched");

    let (written, _) = seen(&exarchate, id).expect("a born agent");
    sync_then(
        "uncertified",
        Err(std::io::Error::other("dispatch sync failed")),
    );
    let result = dispatch(&mut session, uncertified);
    assert_eq!(recorder.sync_count() - before, 2);
    assert!(matches!(
        result,
        Err(Uncommitted::Unavailable(ref failure)) if failure.to_string().contains("dispatch sync failed")
    ));
    assert!(dir.stat("uncertified").is_none());
    let (writes, vitals) = seen(&exarchate, id).expect("a born agent");
    assert_eq!(vitals.state, AgentState::Evaluating);
    assert_eq!(writes, written, "no second shell was told of");
    let context = session.body.log.context();
    assert!(context.pending_calls().eq(["uncertified"]));
    assert!(context.in_flight().is_some(), "the dispatch line survived");
}

#[test]
fn a_cut_during_dispatch_certification_does_not_admit_the_shell_effect() {
    use crate::record::{Cause, Unavailable};

    let mut session = Agent::for_test("system").unwrap();
    let dir = tmp("sealed-dispatch");
    let call = writing("cut-dispatch", &dir.path().join("effect"));
    open_tool_batch(&mut session, vec![call.clone()]);
    let emitter = session.emitter().clone();
    let exarchate = session.fleet.exarchate.clone();
    let root = session.id();
    emitter.before_sync(move || {
        exarchate.exit_root(root, Cause::Cancelled);
        Ok(())
    });
    assert!(matches!(
        dispatch(&mut session, call),
        Err(Uncommitted::Unavailable(Unavailable::Ended))
    ));
    let last = crate::exarchate::commits(&emitter).pop().unwrap();
    assert!(last.values().iter().any(|row| matches!(row,
        Record::Transcript(Transcript::ToolDispatched { id }) if id == "cut-dispatch")));
    emitter.assert_synced_through(last.number());
    assert!(dir.stat("effect").is_none());
}

/// What a panicking call bound is rolled back, with its grant frame; what
/// stood before it stands, a pruned name stays gone, and the shell goes on.
#[test]
fn worker_panic_preserves_completed_bindings_and_clean_context() {
    let mut session = dressed_trunk_over(
        |runtime| runtime.install_builtins(&PANIC_BUILTINS),
        |shell| {
            shell.arm_binding_lease(ral_core::shell::runtime::BindingLease {
                idle_calls: 2,
                large_binding_bytes: u64::MAX,
            });
        },
    );
    let layers = shown_grant_layers(&session);
    for command in ["let pruned = 1", "let kept = 0", "let kept = 1"] {
        run(&mut session, command);
    }
    let panicked = run(&mut session, "let rolled = 1; test-panic-now");
    assert!(panicked.failed);
    assert_eq!(exit_line(&panicked.text), Some("EXIT: 101"));
    assert_eq!(shown_grant_layers(&session), layers);
    let after = run(&mut session, "return $kept");
    assert_eq!(
        (after.failed, exit_line(&after.text)),
        (false, Some("EXIT: 0"))
    );
    assert!(!scope_has(&mut session, "rolled") && !scope_has(&mut session, "pruned"));
}

#[test]
fn a_static_rejection_fails_without_an_exit_and_leaves_the_shell_usable() {
    let mut session = Agent::for_test("system").unwrap();
    let rejected = run(&mut session, "let = = =");
    assert!(rejected.failed);
    assert_eq!(exit_line(&rejected.text), None, "{}", rejected.text);
    assert!(!run(&mut session, "return 1").failed);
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
    let bound = run(&mut session, "let large = 'well over eight bytes long'").text;
    assert_eq!(bound.matches("large binding `large`").count(), 1);
    let after = run(&mut session, "return 1").text;
    assert!(!after.contains("large binding"), "{after}");
}

#[cfg(unix)]
#[test]
fn a_non_zero_exit_carries_the_audit_of_what_already_stands() {
    let mut session = trunk(true);
    session.seed("answer me".into());
    let _exchange = session.take_exchange().expect("the root takes its seed");
    let source = "exarch-agents `reply 'the work stands'\n/bin/sh -c 'exit 3'";
    let result = run(&mut session, source).text;
    assert!(result.contains("EXIT: 3"), "{result}");
    let (remedy, audit) = (
        result.find("recovery: this non-zero exit raised"),
        result.find("audit: this call had already given your reply"),
    );
    assert!(audit.is_some(), "a committed act must be audited: {result}");
    assert!(remedy < audit, "the audit comes last: {result}");
}

#[cfg(unix)]
#[test]
fn the_wall_names_the_workers_that_survived_it() {
    let mut session = Agent::for_test("system").unwrap();
    let source = "let sleeper = spawn \"sleeper\" { /bin/sleep 20 }\n/bin/sleep 20";
    let walled = session.ral(&SessionScope::default().child(), source, 1);
    assert_eq!(exit_line(&walled.text), Some("EXIT: 124"));
    assert!(walled.text.contains("(sleeper)"), "{}", walled.text);
}

#[test]
fn pre_dispatch_disconnect_answers_replaced_before_run_without_partial_effects() {
    let mut session = Agent::for_test("system").unwrap();
    session.engine().transport().disconnect(dropped());
    let Evaluated { text, failed } = run(&mut session, "$[1 + 1]");
    assert!(failed && text.contains("did not run"), "{text}");
    assert!(!text.contains("Partial effects"), "{text}");
    assert_eq!((session.generation(), session.losses), (1, 1));
}

#[test]
fn post_ran_worker_probe_disconnect_preserves_output_and_appends_replacement_notice() {
    use ral_core::carrier::{IdentityTransport, Transport as _};
    use std::sync::{Arc, OnceLock, Weak};

    let engine: Arc<OnceLock<Weak<IdentityTransport>>> = Arc::default();
    let slot = Arc::clone(&engine);
    let builtins: Arc<[BuiltinEntry]> = Arc::new([BuiltinEntry::new(
        Cow::Borrowed("test-disconnect"),
        scheme_test_clear_block_forever,
        "test-only: disconnect the engine from within a run.",
        BuiltinBody::Captured(Arc::new(move |_, _, _| {
            let transport = slot.get().and_then(Weak::upgrade).expect("a live engine");
            transport.disconnect(dropped());
            Ok(ral_core::Value::UNIT)
        })),
    )]);
    let mut session = dressed_trunk(move |runtime| runtime.install_captured_builtins(&builtins));
    let transport = Arc::downgrade(session.engine().identity());
    engine.set(transport).unwrap();
    let Evaluated { text, failed } = run(&mut session, "test-disconnect; return 'preserved'");
    assert!(!failed, "{text}");
    assert!(text.contains("VALUE:\npreserved"), "{text}");
    assert!(text.contains("lost between commands"), "{text}");
    assert_eq!((session.generation(), session.losses), (1, 1));
}

/// Over a silent link a stop returns, in a command and before one; the shell lives on, and is
/// asked nothing more until it has told of what it was asked.
#[cfg(unix)]
#[test]
fn a_stop_over_a_silent_link_returns_and_the_shell_stays() {
    use crate::test_helper::{FakeFactory, Guest};
    use ral_core::carrier::WaitError;
    use ral_core::process::CancelCause;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(20);
    let frozen = Arc::new(AtomicBool::new(false));
    let freeze = |now| frozen.store(now, Ordering::SeqCst);
    let factory = FakeFactory::new([Guest::Freezes(Arc::clone(&frozen))]);
    let launch = crate::agent::TestLaunch::new("system");
    let (mut session, _scratch) = Agent::socket_for_test(launch, factory.clone());
    let dir = tmp("silent-link");
    let quoted = |name: &str| {
        let path = ral_core::path::shown(dir.path().join(name));
        ral_core::syntax::quote_word(&path).into_owned()
    };
    assert!(!run(&mut session, "let kept = $[41]").failed);

    let stop = SessionScope::default().child();
    let stopped = std::thread::scope(|threads| {
        threads.spawn(|| {
            let started = || dir.stat("started").map(drop);
            ral_core::test_helper::eventually(WAIT, started).expect("the command starts");
            freeze(true);
            stop.cancel(CancelCause::Interrupted);
        });
        let source = format!(
            "echo up > {}; /bin/sleep 60; echo no > {}",
            quoted("started"),
            quoted("ended")
        );
        session.ral(&stop, &source, 90)
    });
    assert!(stopped.failed);
    assert!(stopped.text.contains("may run on"), "{}", stopped.text);
    let probe = session.engine().read(&stop, |t| t.workers());
    assert!(
        matches!(probe, Err(WaitError::GivenUp(_))),
        "{:?}",
        probe.err()
    );
    let unsent = session.ral(&stop, &format!("echo no > {}", quoted("unsent")), 10);
    assert!(unsent.text.contains("did not run"), "{}", unsent.text);

    let next = std::thread::scope(|threads| {
        threads.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            freeze(false);
        });
        run(&mut session, "return $[$kept + 1]")
    });
    assert!(next.text.contains("42"), "{}", next.text);
    assert!(dir.stat("ended").is_none() && dir.stat("unsent").is_none());
    assert_eq!((factory.dialled(), factory.reaped()), (1, 0));
}

/// The middle that the result leaves out is read from the file it names, by the
/// agent's own shell and without running the command again.
#[test]
fn what_a_result_leaves_out_is_in_the_file_it_names() {
    let mut session = Agent::for_test("system").unwrap();
    let lines = "each { |n| echo $n } !{range $[1] $[3001]}";
    let text = run(&mut session, lines).text;
    assert!(!text.contains("\n1500\n"), "{text}");
    let (_, rest) = text.split_once("is kept in '").expect("a file is named");
    let (file, _) = rest.split_once('\'').unwrap();
    let read = run(&mut session, &format!("view-text '{file}' $[1500] $[1501]"));
    assert!(read.text.contains("1500") && !read.failed, "{}", read.text);
}

/// Once a Stop or its time has ended a call, a `guard`'s release begins nothing, on its own
/// thread, in a `par` or in a stage, and may still dismiss.
fn a_release_begins_nothing<K>(made: impl FnOnce(TestLaunch) -> (Agent, K)) {
    let mut launch = TestLaunch::new("system");
    let scripts = std::iter::repeat_with(Script::new).take(8);
    launch.policy.provider_source = ProviderSource::scripted(scripts).into();
    let (mut session, _kept) = made(launch);
    let (exarchate, address) = (session.fleet.exarchate.clone(), session.address().clone());
    // Dropped, the owner of an open helper cuts the root.
    let helpers = ["first", "second"].map(|name| helper_of(&session.fleet, &session.mailbox, name));
    let rounds = [(60, CancelCause::Interrupted), (1, CancelCause::TimedOut)];
    for (early, (seconds, cause)) in helpers.iter().zip(rounds) {
        let source = format!(
            r"
        let begin = {{ |name| attempt {{ exarch-agents `start [
            prompt: 'x', name: $name, grant: `inherit, model: `inherit, type: `amnemon] }} }}
        guard {{ return () }} {{ |_|
            try {{ let _ = exarch-agents `await '{0}'; return () }} {{ |_| return () }}
        }} {{ |_ _|
            attempt {{ exarch-schedules `add [trigger: `after '1h', label: 'later', prompt: 'x'] }}
            begin 'direct'
            par $begin ['branch'] $[1]
            !{{ begin 'stage'; echo x }} | from-string
            exarch-agents `dismiss '{0}'
        }}",
            early.name()
        );
        let (since, stop) = (here(&exarchate), SessionScope::default().child());
        let told = std::thread::scope(|threads| {
            threads.spawn(|| {
                let waits = || (address.awaited() == 1).then_some(());
                ral_core::test_helper::eventually(Duration::from_secs(10), waits).unwrap();
                if cause == CancelCause::Interrupted {
                    stop.cancel(cause);
                }
            });
            session.ral(&stop, &source, seconds).text
        });
        let dismissed = early.inspect(|view| view.mail().is_dismissed());
        assert!(dismissed.unwrap(), "{told}");
        assert!(!told.contains("EXIT: 0"), "a `try` caught a stop: {told}");
        let (mut refused, over) = (0, format!("({})", cause.message()));
        for row in records_after(&exarchate, since) {
            match row {
                Record::Control(Control::SessionStarted { .. } | Control::Scheduled { .. }) => {
                    panic!("{cause:?}: {row:?}")
                }
                Record::Display(ViewEvent::HarnessCall { outcome, .. }) => {
                    refused += usize::from(outcome.is_err_and(|why| why.contains(&over)));
                }
                _ => {}
            }
        }
        assert_eq!(refused, 4, "{told}");
    }
}

#[test]
fn a_release_past_its_call_begins_nothing_in_this_process() {
    a_release_begins_nothing(|launch| (Agent::for_test_with(launch).unwrap(), ()));
}

#[cfg(unix)]
#[test]
fn a_release_past_its_call_begins_nothing_over_a_socket() {
    use crate::test_helper::{FakeFactory, Guest};
    a_release_begins_nothing(|launch| {
        Agent::socket_for_test(launch, FakeFactory::new([Guest::Spawns]))
    });
}

/// A worker's write is in the log before what it asks next.
fn a_workers_write_stands_before_its_question<K>(made: impl FnOnce(TestLaunch) -> (Agent, K)) {
    let (mut session, _kept) = made(TestLaunch::new("system"));
    let dir = ral_core::own::OwnDir::for_test("gather").unwrap();
    let file = ral_core::path::shown(dir.path().join("wrote"));
    let file = ral_core::syntax::quote_word(&file);
    let since = here(&session.fleet.exarchate);
    let worker = format!("to-string x > {file}; exarch-agents `stop 'ghost'");
    let source = format!("gather {{ await !{{spawn \"asks\" {{ {worker} }}}} }}");
    let told = run(&mut session, &source).text;
    let rows = records_after(&session.fleet.exarchate, since);
    let at = |wanted: fn(&ViewEvent) -> bool| {
        (rows.iter()).position(|row| matches!(row, Record::Display(event) if wanted(event)))
    };
    let wrote = at(|event| matches!(event, ViewEvent::Change { .. }));
    let asked = at(|event| matches!(event, ViewEvent::HarnessCall { .. }));
    assert!(wrote.is_some() && wrote < asked, "{told}: {rows:?}");
}

#[test]
fn a_workers_write_is_told_before_its_question_in_this_process() {
    a_workers_write_stands_before_its_question(|launch| {
        (Agent::for_test_with(launch).unwrap(), ())
    });
}

#[cfg(unix)]
#[test]
fn a_workers_write_is_told_before_its_question_over_a_socket() {
    use crate::test_helper::{FakeFactory, Guest};
    a_workers_write_stands_before_its_question(|launch| {
        Agent::socket_for_test(launch, FakeFactory::new([Guest::Spawns]))
    });
}
