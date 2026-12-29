//! Cancellation of an in-process dispatch, by strike, signal and scope.
use super::*;
use crate::fact::ExitCode as _;
use crate::process::cancel::{REQUEST_SERIAL, clear_root_request};
use crate::process::{
    CancelCause, RootCause, SessionScope, request_interrupt, request_root_cancel,
};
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
        let run = threads.spawn(|| {
            dispatch_to_report(transport, captured(RUNNING), &mut (), Some(within)).unwrap()
        });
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

/// The session lock holds the run back until the strike has landed on the
/// scope its dispatch opened.
#[test]
fn a_cancel_racing_a_fresh_dispatch_is_not_dropped() {
    let transport = boot(&BARE);
    std::thread::scope(|threads| {
        let session = transport.engine.lock_ignore_poison();
        let run = threads.spawn(|| {
            let run = captured(&format!("{SLEEP} 30"));
            transport.dispatch(DispatchId(1), run, &mut (), None)
        });
        await_that("the dispatch opens its scope", || {
            transport.scopes.current() == Some(DispatchId(1))
        });
        transport.control().cancel(DispatchId(1));
        drop(session);
        await_that("the run ends", || run.is_finished());
    });
}

/// Forwarding lags the key: an interrupt raised at an idle prompt must not
/// unwind the next line.
#[test]
fn an_interrupt_raised_before_a_dispatch_never_reaches_it() {
    let _serial = REQUEST_SERIAL.lock();
    let tmp = tempfile::tempdir().unwrap();
    let transport = at(tmp.path());
    request_interrupt();
    let report = std::thread::scope(|threads| {
        let gated = "sh -c 'until [ -e heard ]; do sleep 0.01; done'";
        let run = threads.spawn(|| eval(&transport, gated));
        await_that("the dispatch goes out", || {
            transport.control().in_flight().is_some()
        });
        transport.control().hear(crate::process::Ambient::Interrupt);
        std::fs::write(tmp.path().join("heard"), "").unwrap();
        run.join().unwrap()
    });
    assert_eq!(code(&report), 0);
}

/// An interrupt ends the run alone; a root request ends the session too.
#[test]
fn a_forwarded_signal_reaches_the_run_in_flight() {
    let _serial = REQUEST_SERIAL.lock();
    let requests = [
        (request_interrupt as fn(), 130, None),
        (|| request_root_cancel(RootCause::Aborted), 131, Some(131)),
        (
            || request_root_cancel(RootCause::Terminated),
            143,
            Some(143),
        ),
    ];
    for (raise, status, ended) in requests {
        let tmp = tempfile::tempdir().unwrap();
        let transport = at(tmp.path());
        let signals = transport.control().forward_signals().unwrap();
        let within = SessionScope::default().child();
        let report = struck(tmp.path(), &transport, &within, raise);
        drop(signals);
        clear_root_request();
        assert_eq!(code(&report), status);
        assert_eq!(transport.session_ended(), Ok(ended));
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
    assert_eq!(transport.session_ended(), Ok(None));
    assert_eq!(eval(&transport, "$[1 + 1]").code(), 0);
}

#[test]
fn terminate_reaches_a_foreign_scope_before_open_and_mid_run() {
    for before_open in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let transport = at(tmp.path());
        let within = SessionScope::default().child();
        let end = || transport.control().end(RootCause::Terminated);
        let report = if before_open {
            end();
            dispatch_to_report(&transport, captured(RUNNING), &mut (), Some(&within)).unwrap()
        } else {
            struck(tmp.path(), &transport, &within, end)
        };
        assert_eq!(code(&report), 143, "before_open={before_open}");
        assert_eq!(tmp.path().join("running").exists(), !before_open);
        assert_eq!(within.cause(), None, "the foreign parent stays live");
        assert_eq!(transport.session_ended(), Ok(Some(143)));
    }
}
