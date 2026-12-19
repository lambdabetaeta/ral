//! Spawn-boundary report attribution, retained requests, and surrendered survivors.

use super::{Launch, Unstarted};
use crate::authority::sandbox::ProgramLaunch;
use crate::fact::FailureCode as _;
use crate::process::report::{Report, StartupReporter};
use crate::process::{CancelCause, Ownership, Placement, Scope, ScopeNode, SessionScope};
use crate::test_helper::terminal::{self, Mode, PrivatePty};
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::mpsc;

fn report() -> (Report, StartupReporter) {
    let (reader, writer) = crate::process::cloexec_socketpair().unwrap();
    let startup = StartupReporter::new(writer.try_clone().unwrap().into()).unwrap();
    (Report::new(reader, writer.into()), startup)
}

/// Use a synthetic wrapper when the test specifies a wrapped lifetime.
fn reported(
    cmd: std::process::Command,
    report: Report,
    wrapped: Option<Ownership>,
) -> ProgramLaunch {
    #[cfg(target_os = "linux")]
    if let Some(ownership) = wrapped {
        return ProgramLaunch::Wrapped(super::WrappedLaunch::synthetic(
            cmd,
            crate::fact::LauncherRole::Bwrap,
            ownership,
            report,
        ));
    }
    assert!(wrapped.is_none(), "wrapped launches require Linux");
    ProgramLaunch::Direct(Launch::trampolined(cmd, report))
}

fn kept(launch: ProgramLaunch, placement: Placement, scope: &Scope) -> Unstarted {
    launch
        .spawn(placement, scope)
        .err()
        .expect("the report must prevent a kept spawn from succeeding")
}

fn detached(launch: ProgramLaunch, scope: &Scope) -> Unstarted {
    launch
        .spawn_detached(scope)
        .expect_err("the report must prevent a detached spawn from succeeding")
}

#[cfg(target_os = "linux")]
#[test]
fn a_wrappers_failed_exec_is_refused_kept_and_detached() {
    for surrender in [false, true] {
        let (report, _startup) = report();
        let mut cmd = std::process::Command::new("/ral-no-such-wrapper-exists");
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let ownership = if surrender {
            Ownership::Surrendered
        } else {
            Ownership::Kept
        };
        let launch = super::WrappedLaunch::synthetic(
            cmd,
            crate::fact::LauncherRole::Bwrap,
            ownership,
            report,
        );
        let scope = SessionScope::default().child();
        let why = if surrender {
            launch.spawn_detached(&scope).err()
        } else {
            launch.spawn(Placement::Inherit, &scope).err()
        };
        let Some(Unstarted::Refused(why)) = why else {
            panic!("the wrapper's exec failure must be a refusal: {why:?}");
        };
        assert!(matches!(&why.reason, crate::fact::Reason::Launch(failure)
            if matches!(**failure, crate::fact::LaunchFailure::Launcher(crate::fact::LauncherFailure::Exec { .. }))));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_wrappers_unstarted_report_preserves_the_programs_errno_kept_and_detached() {
    for surrender in [false, true] {
        for errno in [libc::ENOENT, libc::EACCES, libc::ENOEXEC] {
            let scope = SessionScope::default().child();
            let why = if surrender {
                let (report, startup) = report();
                startup.unstarted(
                    &io::Error::from_raw_os_error(errno),
                    crate::fact::LaunchImageSubject::File("test".into()),
                );
                let mut cmd = std::process::Command::new("/bin/sh");
                cmd.args(["-c", "exit 0"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                detached(reported(cmd, report, Some(Ownership::Surrendered)), &scope)
            } else {
                let dir = tempfile::tempdir().unwrap();
                let launch = super::WrappedLaunch::stand_in(
                    super::StandIn::FailsToStart(errno),
                    std::process::Stdio::null(),
                    dir.path(),
                );
                kept(ProgramLaunch::Wrapped(launch), Placement::Inherit, &scope)
            };
            assert!(
                matches!(why, Unstarted::Program(ref e) if e.raw_os_error() == Some(errno)),
                "{why:?}"
            );
        }
    }
}

/// The shell records its own pid after the detached fork, then explicitly
/// blocks on its checkpoint. Readiness proves the pid record is complete.
fn waiting_child(
    pty: Option<&PrivatePty>,
) -> (
    std::process::Command,
    tempfile::NamedTempFile,
    terminal::Checkpoint,
) {
    let pid = tempfile::NamedTempFile::new().unwrap();
    let (observer, child) = terminal::checkpoints().unwrap();
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args([
        "-c",
        if pty.is_some() {
            "set -e; printf '%s\\n' \"$$\" > \"$1\"; stty -echo -icanon; printf R; IFS= read -r release <&1; printf A; IFS= read -r release <&1"
        } else {
            "set -e; printf '%s\\n' \"$$\" > \"$1\"; printf R; IFS= read -r release <&1; printf A; IFS= read -r release <&1"
        },
        "ral-spawn-regression",
    ]).arg(pid.path());
    cmd.stdin(pty.map_or_else(std::process::Stdio::null, |pty| {
        pty.slave().try_clone().unwrap().into()
    }))
    .stdout(child.into_stdio())
    .stderr(std::process::Stdio::null());
    (cmd, pid, observer)
}

fn child_pid(file: &std::fs::File) -> i32 {
    let mut bytes = [0; 32];
    let count = file.read_at(&mut bytes, 0).unwrap();
    std::str::from_utf8(&bytes[..count])
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// Whether `pid` is no child of ours any more: reaped, not merely killed.
fn reaped(pid: i32) -> bool {
    // SAFETY: this call only inspects, or reaps, this specific child.
    let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    waited == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
}

fn assert_reaped(pid: i32) {
    // SAFETY: this call only inspects this specific child's pid.
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "the failed child still exists"
    );
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    assert!(reaped(pid), "spawn must reap, not merely kill");
}

fn interrupt_startup(
    startup: StartupReporter,
    scope: &ScopeNode,
    stop: bool,
) -> Option<StartupReporter> {
    if stop {
        scope.cancel(CancelCause::Cancelled);
        // Keep the writer open so the reader sees the cancellation before EOF.
        Some(startup)
    } else {
        startup.refused(crate::test_helper::REFUSAL);
        None
    }
}

fn assert_failure(why: Unstarted, stop: bool) {
    if stop {
        assert!(
            matches!(&why, Unstarted::Stopped(c) if c.cause == CancelCause::Cancelled),
            "{why:?}"
        );
    } else {
        assert_eq!(
            crate::test_helper::refusal(why),
            crate::test_helper::REFUSAL
        );
    }
}

fn tenant_report_failure(pty: &PrivatePty, wrapped: bool) {
    let before = pty.cooked_modes();
    let (cmd, pid, mut ready) = waiting_child(Some(pty));
    let (report, startup) = report();
    let scope = SessionScope::default().child();
    let lease = crate::process::TerminalLease::mint_at_startup(true).unwrap();
    let permit = crate::process::TerminalAccess::ExplicitLoan
        .reach(Some(&lease), &scope, false)
        .unwrap();
    let snapshot = crate::process::TerminalSnapshot::capture(permit);
    let launch = reported(cmd, report, wrapped.then_some(Ownership::Kept));
    let (finished, finish) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let why = kept(launch, Placement::Tenant(snapshot), &scope);
        finished.send(why).unwrap();
    });
    ready.expect(b'R').unwrap();
    let changed = rustix::termios::tcgetattr(pty.slave()).unwrap();
    assert!(
        !changed
            .local_modes
            .intersects(rustix::termios::LocalModes::ECHO | rustix::termios::LocalModes::ICANON)
    );
    startup.refused(crate::test_helper::REFUSAL);
    let why = finish
        .recv_timeout(terminal::WAIT)
        .expect("failed birth must settle");
    worker.join().unwrap();
    assert_failure(why, false);
    assert_reaped(child_pid(pid.as_file()));
    terminal::assert_modes(&rustix::termios::tcgetattr(pty.slave()).unwrap(), &before);
}

/// A request that records, when it is released, whether its child was
/// reaped by then.
struct Released {
    child: Option<i32>,
    reaped: mpsc::Sender<bool>,
}

impl Drop for Released {
    fn drop(&mut self) {
        let _ = self.reaped.send(self.child.is_some_and(reaped));
    }
}

/// The request holds what teardown must outlive, a tenant's saved terminal
/// modes: a failed birth releases it only once the child is reaped.
#[test]
#[allow(
    clippy::result_large_err,
    reason = "the landing returns its request beside the refusal, as every landing does"
)]
fn a_failed_birth_releases_its_request_only_after_reaping() {
    use crate::fact::{
        LaunchFailure, PrepareCause, PrepareFailure, PrepareStep, PrepareSubject, Reason,
    };

    let (reaped, released) = mpsc::channel();
    let mut launch = Launch::new("/bin/sh");
    launch.args(["-c", "sleep 1000"]);
    let why = launch
        .born(
            &crate::process::group::Step::NewLeader,
            Released {
                child: None,
                reaped,
            },
            &SessionScope::default().child(),
            |mut request, leader, _| {
                request.child = Some(leader.label().as_raw());
                let refusal =
                    super::handover_refused(leader, &io::Error::from_raw_os_error(libc::EIO));
                Err::<((), crate::process::TerminalGuard), _>((
                    request,
                    Unstarted::Refused(refusal),
                ))
            },
        )
        .err()
        .expect("a refused landing fails the birth");
    assert!(
        matches!(&why, Unstarted::Refused(error)
            if matches!(&error.reason, Reason::Launch(failure)
                if matches!(failure.as_ref(), LaunchFailure::Prepare(PrepareFailure {
                    step: PrepareStep::TerminalHandover,
                    subject: PrepareSubject::Group(_),
                    cause: PrepareCause::Io(cause),
                }) if **cause == crate::io::failure(&io::Error::from_raw_os_error(libc::EIO))))),
        "{why:?}"
    );
    assert_eq!(released.try_recv(), Ok(true), "released before the reap");
}

#[cfg(target_os = "linux")]
#[test]
fn wrapped_startup_failure_kills_the_transferred_payload_group() {
    crate::test_helper::subprocess::isolated(
        "process::launch::regression_tests::wrapped_startup_failure_kills_the_transferred_payload_group",
        || {
            for stop in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let (mut ours, theirs) = terminal::checkpoints().unwrap();
                let then = if stop {
                    super::StandIn::Holds
                } else {
                    super::StandIn::Refuses
                };
                let launch = ProgramLaunch::Wrapped(super::WrappedLaunch::stand_in(
                    then,
                    theirs.into_stdio(),
                    dir.path(),
                ));
                let scope = SessionScope::default().child();
                let worker_scope = Scope::clone(&scope);
                let (finished, finish) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    finished
                        .send(kept(launch, Placement::Inherit, &worker_scope))
                        .unwrap();
                });
                ours.expect(super::StandIn::HELD)
                    .expect("the group must be handed over and acknowledged");
                if stop {
                    scope.cancel(CancelCause::Cancelled);
                }
                let why = finish
                    .recv_timeout(terminal::WAIT)
                    .expect("wrapper cleanup must settle");
                worker.join().unwrap();
                assert_failure(why, stop);
                // Nothing here ends the trampoline's stdin: only the kill ends it.
                ours.ended().expect("the kill must end the payload's group");
            }
        },
    );
}

#[test]
fn a_direct_tenants_refused_report_reaps_and_restores_modes() {
    terminal::isolated(
        "process::launch::regression_tests::a_direct_tenants_refused_report_reaps_and_restores_modes",
        Mode::NonControlling,
        |pty| tenant_report_failure(pty, false),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_wrapped_tenants_refused_report_reaps_and_restores_modes() {
    terminal::isolated(
        "process::launch::regression_tests::a_wrapped_tenants_refused_report_reaps_and_restores_modes",
        Mode::NonControlling,
        |pty| tenant_report_failure(pty, true),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn failed_wrapped_startup_kills_and_reaps_the_wrapper() {
    crate::test_helper::subprocess::isolated(
        "process::launch::regression_tests::failed_wrapped_startup_kills_and_reaps_the_wrapper",
        || {
            for stop in [false, true] {
                let (cmd, pid, mut ready) = waiting_child(None);
                let (report, startup) = report();
                let scope = SessionScope::default().child();
                let worker_scope = Scope::clone(&scope);
                let launch = reported(cmd, report, Some(Ownership::Kept));
                let (finished, finish) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    finished
                        .send(kept(launch, Placement::Inherit, &worker_scope))
                        .unwrap();
                });
                ready.expect(b'R').unwrap();
                let _open_report = interrupt_startup(startup, &scope, stop);
                let why = finish
                    .recv_timeout(terminal::WAIT)
                    .expect("wrapper cleanup must settle");
                worker.join().unwrap();
                assert_failure(why, stop);
                assert_reaped(child_pid(pid.as_file()));
            }
        },
    );
}

fn detached_report_failure(wrapped: bool) {
    for stop in [false, true] {
        let (cmd, pid, mut ready) = waiting_child(None);
        let (report, startup) = report();
        let scope = SessionScope::default().child();
        let worker_scope = Scope::clone(&scope);
        let launch = reported(cmd, report, wrapped.then_some(Ownership::Surrendered));
        let (finished, finish) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            finished.send(detached(launch, &worker_scope)).unwrap();
        });
        ready.expect(b'R').unwrap();
        let _open_report = interrupt_startup(startup, &scope, stop);
        let why = finish
            .recv_timeout(terminal::WAIT)
            .expect("detached report wait must settle");
        worker.join().unwrap();
        assert_failure(why, stop);
        let pid = child_pid(pid.as_file());
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        // Execution after spawn returned proves survival, unlike kill(pid, 0),
        // which can also succeed for a zombie. EOF also releases on failure.
        ready.release_line().unwrap();
        ready
            .expect(b'A')
            .expect("the surrendered survivor must still execute");
        ready.release_line().unwrap();
    }
}

#[test]
fn a_direct_detached_refused_or_stopped_report_leaves_its_survivor_alive() {
    crate::test_helper::subprocess::isolated(
        "process::launch::regression_tests::a_direct_detached_refused_or_stopped_report_leaves_its_survivor_alive",
        || detached_report_failure(false),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn detached_wrapped_startup_failure_leaves_the_survivor_alive() {
    crate::test_helper::subprocess::isolated(
        "process::launch::regression_tests::detached_wrapped_startup_failure_leaves_the_survivor_alive",
        || detached_report_failure(true),
    );
}

#[test]
fn a_nonexistent_cwd_is_spawn_before_setup_not_stdio_or_program_failure() {
    let temp = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new("/bin/true");
    command.current_dir(temp.path().join("absent"));
    let why = kept(
        ProgramLaunch::Direct(Launch::from_command(command)),
        Placement::Inherit,
        &SessionScope::default().child(),
    );
    let Unstarted::Refused(error) = why else {
        panic!("missing cwd is not a program exec error: {why:?}");
    };
    assert_eq!(error.failure_code().get(), 1);
    assert!(matches!(&error.reason, crate::fact::Reason::Launch(failure)
        if matches!(&**failure, crate::fact::LaunchFailure::Launcher(
            crate::fact::LauncherFailure::SpawnBeforeSetup {
                subject: crate::fact::LaunchImageSubject::File(image),
                cause,
            }
        ) if image == "/bin/true" && cause.raw == Some(libc::ENOENT))));
}

#[test]
fn an_unmarked_non_native_failure_keeps_its_io_cause() {
    let error = io::Error::from(io::ErrorKind::InvalidInput);
    let cause = crate::io::failure(&error);
    let why = super::fork::<()>(
        std::process::Command::new("/bin/true"),
        None,
        super::setup::Evidence::new().unwrap(),
        |_, _| Err(crate::process::SpawnError::Prepare(error)),
    )
    .unwrap_err();
    let Unstarted::Refused(error) = why else {
        panic!("request construction is ral's failure");
    };
    assert_eq!(error.failure_code().get(), 1);
    assert!(matches!(&error.reason, crate::fact::Reason::Launch(failure)
        if matches!(&**failure, crate::fact::LaunchFailure::Launcher(
            crate::fact::LauncherFailure::NonNativeExecError {
                subject: crate::fact::LaunchImageSubject::File(image),
                cause: actual,
            }
        ) if image == "/bin/true" && **actual == cause)));
}

#[test]
fn a_detached_setup_failure_retains_the_failed_session_limit() {
    let mut launch = Launch::new("/bin/true");
    launch.limit_session(crate::process::ChildLimits {
        open_files: Some(u64::MAX - 1),
        ..Default::default()
    });
    let why = launch
        .spawn_detached(&SessionScope::default().child())
        .unwrap_err();
    let Unstarted::Refused(error) = why else {
        panic!("failed setup must refuse the launch");
    };
    assert_eq!(error.failure_code().get(), 1);
    assert!(matches!(&error.reason, crate::fact::Reason::Launch(failure)
    if matches!(&**failure, crate::fact::LaunchFailure::Prepare(crate::fact::PrepareFailure {
        step: crate::fact::PrepareStep::SessionLimit,
        subject: crate::fact::PrepareSubject::SessionLimit(crate::fact::SessionLimit::OpenFiles),
        cause: crate::fact::PrepareCause::Io(_),
    }))));
}
