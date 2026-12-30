//! Cancellation of an in-process dispatch, by scope, signal and session end.
use super::*;
use crate::fact::ExitCode as _;
use crate::process::cancel::REQUEST_SERIAL;
use crate::process::{Ambient, CancelCause, RootCause, SessionScope, until_a_signal};
use crate::shell::runtime::CapturePolicy;
use crate::test_helper::{SLEEP, eventually};

const WAIT: Duration = Duration::from_secs(5);
const RUNNING: &str = "sh -c 'touch running; exec sleep 30'";

/// Poll until `done`, within [`WAIT`].
#[track_caller]
fn await_that(what: &str, done: impl Fn() -> bool) {
    assert!(
        eventually(WAIT, || done().then_some(())).is_some(),
        "{what} within {WAIT:?}"
    );
}

/// The report of a sleeping dispatch under `within`, after `strike` once its
/// child runs.
fn struck(
    dir: &std::path::Path,
    transport: &IdentityTransport,
    within: &Scope,
    strike: impl FnOnce(),
) -> Report {
    std::thread::scope(|threads| {
        let run = Run {
            trail: Some(CapturePolicy::Off),
            ..captured(RUNNING)
        };
        let run = threads.spawn(|| dispatch_to_report(transport, run, &mut (), within).unwrap());
        await_that("the child starts", || dir.join("running").exists());
        strike();
        await_that("the run ends", || run.is_finished());
        run.join().unwrap()
    })
}

fn code(report: &Report) -> u8 {
    let Report::Ran(RunResult { ending, .. }) = report else {
        panic!("the run reaches evaluation: {report:?}")
    };
    ending.code()
}

/// The session lock holds the run back while its `within` is struck.
#[test]
fn a_cancel_racing_a_fresh_dispatch_is_not_dropped() {
    let transport = boot(&BARE);
    let within = SessionScope::default().child();
    std::thread::scope(|threads| {
        let session = transport.engine.lock_ignore_poison();
        let run = threads.spawn(|| {
            let run = captured(&format!("{SLEEP} 30"));
            transport.dispatch(DispatchId(1), run, &mut (), &within)
        });
        within.cancel(CancelCause::Cancelled);
        drop(session);
        await_that("the run ends", || run.is_finished());
    });
}

/// `within` counts interrupts from its making, not from the dispatch.
#[test]
fn a_dispatch_hears_the_interrupts_since_its_scope_was_made() {
    let _serial = REQUEST_SERIAL.lock();
    let transport = boot(&BARE);
    let before = until_a_signal();
    Ambient::Interrupt.raise();
    for (within, status) in [(before, 130), (until_a_signal(), 0)] {
        let run = captured("$[1 + 1]");
        let report = dispatch_to_report(&transport, run, &mut (), &within).unwrap();
        assert_eq!(code(&report), status);
    }
}

#[test]
fn cancelling_within_interrupts_an_in_flight_identity_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let transport = at(tmp.path());
    let within = SessionScope::default().child();
    let report = struck(tmp.path(), &transport, &within, || {
        within.cancel(CancelCause::Interrupted);
    });
    assert_eq!(code(&report), 130);
    let told = format!("{report:?}");
    assert!(told.contains("exec sleep"), "the struck command: {told}");
    assert_eq!(transport.session_ended(), Ok(None));
    assert_eq!(eval(&transport, "$[1 + 1]").code(), 0);
}

#[test]
fn terminate_reaches_a_foreign_scope_before_open_and_mid_run() {
    for before_open in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let transport = at(tmp.path());
        let within = SessionScope::default().child();
        let end = || transport.scopes.end(RootCause::Terminated);
        let report = if before_open {
            end();
            dispatch_to_report(&transport, captured(RUNNING), &mut (), &within).unwrap()
        } else {
            struck(tmp.path(), &transport, &within, end)
        };
        assert_eq!(code(&report), 143, "before_open={before_open}");
        assert_eq!(tmp.path().join("running").exists(), !before_open);
        assert_eq!(within.cause(), None, "the foreign parent stays live");
        assert_eq!(transport.session_ended(), Ok(Some(143)));
    }
}
