//! The in-process carrier: cancellation, enquiries, recovery and probes.
use super::*;
use crate::authority::policy::GrantStack;
use crate::carrier::testkit::{BARE, attach, boot, boot_at, definition, eval};
use crate::carrier::{Dispatching, Stoppable, dispatch_to_report};
use crate::fact::{ConnectionFailure, ConnectionFault};
use crate::path::EnginePath;
use crate::process::{CancelCause, ScopeNode};
use crate::protocol::{Ending, FreshSession, Report, RunResult};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{EventSink, SurfaceSink, Surfaced};
use crate::source::SourceOrigin;
use std::time::Duration;

#[cfg(unix)]
mod cancel;

fn captured(source: &str) -> Run {
    Run::captured(source, SourceOrigin::named("<test>"))
}

/// A bare engine seated at `dir`.
fn at(dir: &std::path::Path) -> IdentityTransport {
    let cwd = EnginePath::Host(dir.to_path_buf());
    boot_at(
        &BARE,
        Attach::fresh(attach(&BARE).engine, FreshSession::new(cwd)),
    )
}

// ── Enquiries ─────────────────────────────────────────────────────────

#[test]
fn a_run_with_no_enquiry_handler_is_told_where_to_ask() {
    use crate::shell::runtime::{Break, Mooring};
    let shell = crate::test_helper::core_shell();
    let Err(Break::Error(error)) = shell.enquire(&Mooring::adrift(), FOValue::Unit) else {
        panic!("no enquiry handler is installed");
    };
    let advice = error.reason.advice();
    assert!(matches!(&advice[..], [one] if one.contains("in the foreground")));
}

/// Asks its own transport, as `reenter` does, while answering.
struct Reentrant<'a> {
    transport: &'a IdentityTransport,
    reenter: fn(&IdentityTransport),
}

impl Host for Reentrant<'_> {
    fn listener(&self) -> SurfaceSink {
        Arc::new(())
    }
    fn enquire(&mut self, request: FOValue, _: &Scope) -> Result<FOValue, Error> {
        (self.reenter)(self.transport);
        Ok(request)
    }
}

#[test]
fn an_enquiry_handler_cannot_reenter_its_transport() {
    let transport = boot(&BARE);
    let _dispatching = Dispatching::enter(&Stoppable {
        transport: &transport,
        within: &crate::process::SessionScope::default(),
    });
    for (name, reenter) in [
        ("probe", (|t| drop(t.cwd())) as fn(&IdentityTransport)),
        ("end", |t| assert!(t.end().is_ok())),
        ("dispatch", |t| {
            let within = crate::process::SessionScope::default();
            drop(dispatch_to_report(t, captured(""), &mut (), &within));
        }),
    ] {
        let mut host = Reentrant {
            transport: &transport,
            reenter,
        };
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            host.enquire(
                FOValue::Unit,
                &crate::process::SessionScope::default().child(),
            )
        }))
        .expect_err(name);
        let message = panic.downcast_ref::<String>().map(String::as_str);
        let message = message.or_else(|| panic.downcast_ref::<&str>().copied());
        assert!(
            message.is_some_and(|text| text.contains("reentrant session access")),
            "{name}: {message:?}"
        );
    }
}

/// The run is still under way when its host hears of the surface, and stops it.
#[test]
fn a_run_in_this_process_is_heard_as_it_goes() {
    struct Stops(ScopeNode);
    impl EventSink for Stops {
        fn emit(&self, _: Surfaced, _: &Scope) {
            self.0.cancel(CancelCause::Cancelled);
        }
    }
    struct Hearing(SurfaceSink);
    impl Host for Hearing {
        fn listener(&self) -> SurfaceSink {
            self.0.clone()
        }
        fn enquire(&mut self, _: FOValue, _: &Scope) -> Result<FOValue, Error> {
            unreachable!("nothing is asked")
        }
    }
    static DEFINITIONS: [EngineDefinition; 1] = [definition(
        "surfacing",
        |spec| {
            let mut runtime = (BARE[0].runtime)(spec)?;
            runtime.install_builtins(crate::shell::builtins::SURFACE_BUILTIN);
            Ok(runtime)
        },
        |_, _| Ok(GrantStack::default()),
    )];
    let within = crate::process::SessionScope::default().child();
    let mut host = Hearing(Arc::new(Stops(within.clone())));
    let source = format!("surface `running\n{} 30", crate::test_helper::SLEEP);
    let report = dispatch_to_report(&boot(&DEFINITIONS), captured(&source), &mut host, &within);
    assert!(
        matches!(
            report,
            Ok(Report::Ran(RunResult {
                ending: Ending::Stopped(CancelCause::Cancelled),
                ..
            }))
        ),
        "{report:?}"
    );
}

// ── Recovery and teardown ─────────────────────────────────────────────

/// A panic is a reported ending; the rolled-back session remains usable.
#[test]
fn a_panicking_dispatch_reports_and_the_session_survives() {
    static PANICKY: [EngineDefinition; 1] = [definition(
        "panicky",
        |spec| {
            let mut runtime = crate::Builtins::default().runtime(spec.terminal)?;
            runtime.install_builtins(&crate::test_helper::BOOM);
            Ok(runtime)
        },
        |_, _| Ok(GrantStack::default()),
    )];
    let transport = boot(&PANICKY);
    let report = eval(&transport, "echo before; boom");
    assert_eq!(report.code(), crate::fact::PANIC_CODE);
    let Report::Ran(RunResult {
        ending: Ending::Panic(text),
        rendered,
        captured: None,
        trail,
        ..
    }) = report
    else {
        panic!("a panicking run reports its panic and keeps no bytes: {report:?}");
    };
    assert!(text.contains("boom"), "{text:?}");
    assert!(rendered.contains("run panicked"), "{rendered:?}");
    assert_eq!(trail, []);
    assert_eq!(eval(&transport, "$[1 + 1]").code(), 0);
}

/// A live ticket stands for a worker that ignores cancellation past the
/// drain grace.
#[test]
fn identity_end_reports_workers_that_outlive_teardown() {
    let transport = boot(&BARE);
    let ticket = {
        let shell = &mut transport.engine.lock_ignore_poison().shell;
        shell.set_worker_drain_grace(Duration::from_millis(5));
        shell.session.workers.live_ticket()
    };
    for _ in 0..2 {
        assert_eq!(transport.end(), Err(NonZeroUsize::MIN));
    }
    drop(ticket);
    assert_eq!(transport.end(), Ok(()));
}

#[test]
fn a_disconnected_identity_keeps_its_first_cause_and_refuses_everything() {
    let transport = boot(&BARE);
    let first = Disconnect::Lost(ConnectionFailure::Faulted(
        ConnectionFault::ReadingForDispatch,
    ));
    assert_eq!(transport.disconnect(first.clone()), first);
    let later = Disconnect::Lost(ConnectionFailure::Closed(
        crate::fact::ConnectionClosed::TransportDropped,
    ));
    assert_eq!(transport.disconnect(later), first);
    assert_eq!(
        transport.cwd(),
        Err(ProbeError::Unanswered(WaitError::Disconnected(
            first.clone()
        )))
    );
    assert_eq!(
        dispatch_to_report(
            &transport,
            captured("$[1 + 1]"),
            &mut (),
            &crate::process::SessionScope::default(),
        ),
        Err(DispatchLoss::NotSent(WaitError::Disconnected(first)))
    );
}

// ── Probes ────────────────────────────────────────────────────────────

/// A layer that withholds the net and reads one folder.
fn granted() -> crate::authority::policy::Layer {
    use crate::authority::grant::value::{Grant, Item, Side, listed};
    use crate::test_helper::{Tree, absolute};
    crate::test_helper::layer(Grant {
        allow: Side {
            read: listed([absolute(Tree::nowhere().at("/ral-probe/work"))]),
            ..Side::default()
        },
        deny: Side {
            net: Some(vec![Item::Any]),
            ..Side::default()
        },
    })
}

#[test]
fn grants_answers_the_sessions_written_layers() {
    static GRANTED: [EngineDefinition; 1] = [definition("granted", BARE[0].runtime, |_, _| {
        Ok(GrantStack::of_chain(vec![vec![granted()]]))
    })];
    let shown = boot(&GRANTED).grants().unwrap();
    assert_eq!(shown.layers, [granted().written()]);
    assert!(!shown.gpu_unheld);
    assert!(!shown.exec_spawn_only);
}

#[test]
fn probes_read_the_sessions_environment_bindings_and_end() {
    let env = crate::environ::EnvVars::from_pairs([("PROBE_TEST_VAR", "42")]).unwrap();
    let mut request = attach(&BARE);
    let Origin::Fresh(session) = &mut request.origin else {
        unreachable!()
    };
    session.env = env;
    let transport = boot_at(&BARE, request);
    assert_eq!(transport.env_var("PROBE_TEST_VAR_ABSENT"), Ok(None));
    assert_eq!(transport.env_var("PROBE_TEST_VAR"), Ok(Some("42".into())));

    eval(&transport, "let probe_row = 7");
    let names = transport.completion_names().unwrap().bindings;
    assert!(names.iter().any(|name| name == "probe_row"));

    assert_eq!(transport.session_ended(), Ok(None));
    transport.scopes.end(crate::process::RootCause::Terminated);
    assert_eq!(transport.session_ended(), Ok(Some(143)));
}

#[test]
fn path_probes_start_at_the_engines_cwd_and_expand_no_sigil() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("~/inside")).unwrap();
    std::fs::write(tmp.path().join("~/five"), b"12345").unwrap();
    let transport = at(tmp.path());
    let list = |dir| {
        let entries = transport.path_entries(dir).unwrap();
        let mut names: Vec<_> = entries.into_iter().map(|e| (e.name, e.dir)).collect();
        names.sort();
        names
    };
    assert_eq!(list("."), [("~".into(), true)]);
    assert_eq!(list("~"), [("five".into(), false), ("inside".into(), true)]);
    assert_eq!(transport.path_bytes("."), Ok(5));
}

#[test]
fn a_childs_profile_is_resolved_by_its_definition() {
    let runtime = Arc::new((BARE[0].runtime)(&attach(&BARE).engine).unwrap());
    let shell = crate::test_helper::core_shell();
    let child = |grant| {
        let origin = Origin::Child(shell.marshal(&grant));
        IdentityTransport::make(Arc::clone(&runtime), &BARE[0], origin)
    };
    assert!(child(SpawnGrant::Inherit).is_ok());
    let Err(refusal) = child(SpawnGrant::Profile("confined".into())) else {
        panic!("the bare definition refuses profiles")
    };
    let none = crate::fact::StateFailure::NoChildEngines;
    assert_eq!(refusal.reason, crate::fact::Reason::State(Box::new(none)));
}
