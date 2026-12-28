//! `ral --warrant <w> <r>` enters confinement before running the image.
//! Linux supervises it, inside bwrap or a guest jail; macOS becomes it, but
//! supervises one that has a terminal, which would go with its session's leader.
//! A kept Linux launch transfers its group before starting the image.

use super::super::launch::ProgramImage;
use super::{Confined, Slots, Warrant};
use crate::fact::{
    HandoffField, LaunchFailure, LaunchImageSubject, PrepareCause, PrepareFailure, PrepareStep,
    WarrantFailure,
};
use crate::path::{RealPath, shown};
#[cfg(target_os = "linux")]
use crate::process::Ownership;
use crate::process::report::StartupReporter;
use crate::site::{Silent, site};
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use {
    crate::fact::{ExitCode as _, LauncherFailure, OsFailure},
    libc::c_int,
    rustix::process::Pid,
    std::io::{self, Read},
    std::os::fd::{AsFd, BorrowedFd},
    std::sync::atomic::{AtomicI32, Ordering},
};

/// Fallback exit status when the program did not start.
const UNSTARTED: u8 = 126;

/// Serve the warrant and report slots, plus the stream slots with bwrap.
pub(crate) fn serve_warrant(args: &[OsString]) -> u8 {
    match received(args) {
        Ok((slots, startup_report)) => match Warrant::confine(slots) {
            Ok(confined) => confined.run(startup_report),
            Err(why) => {
                startup_report.refused(why);
                UNSTARTED
            }
        },
        Err(e) => {
            crate::io::terminal::cmd_error("ral", &terminal_refusal(&e));
            UNSTARTED
        }
    }
}

/// Lead a session on the private terminal, if the streams have one. The person's
/// has a session already, and would refuse.
pub(super) fn take_terminal() -> Result<(), LaunchFailure> {
    use rustix::process;
    let Some(terminal) = terminal() else {
        return Ok(());
    };
    // Refused to a session's leader alone, which this then is.
    let _ = process::setsid();
    process::ioctl_tiocsctty(terminal).map_err(|e| {
        LaunchFailure::Prepare(PrepareFailure {
            step: PrepareStep::TerminalToChild,
            cause: PrepareCause::Io(Box::new(crate::io::failure(&e.into()))),
        })
    })
}

/// The terminal among the streams.
fn terminal() -> Option<BorrowedFd<'static>> {
    use rustix::{stdio, termios::isatty};
    let mut streams = [stdio::stdin(), stdio::stdout(), stdio::stderr()].into_iter();
    streams.find(|fd| isatty(fd))
}

fn terminal_refusal(failure: &LaunchFailure) -> String {
    use std::fmt::Write as _;
    let mut message = failure.to_string();
    for advice in failure.advice() {
        let _ = write!(message, "\nhint: {advice}");
    }
    message
}

/// The slots `args` name, and the report socket at the second.
fn received(args: &[OsString]) -> Result<(Slots, StartupReporter), LaunchFailure> {
    let slots = Slots::parse(args).map_err(LaunchFailure::Warrant)?;
    let at = slots.report;
    let fd = at.take().ok_or_else(|| {
        LaunchFailure::Warrant(WarrantFailure::MissingDescriptor {
            field: HandoffField::Report,
            fd: at.fd(),
        })
    })?;
    let startup_report = StartupReporter::new(fd)
        .ok_or_else(|| LaunchFailure::Warrant(WarrantFailure::NotReportSocket(at.fd())))?;
    Ok((slots, startup_report))
}

/// Run the bundled `tool` in this process.
fn serve(tool: &str, args: Vec<String>) -> u8 {
    crate::uutils::serve(tool.as_ref(), args.into_iter().map(Into::into))
}

/// The host file `real`, run under the spelling `arg0` it was named by.
fn program(real: &RealPath, arg0: &Path, args: Vec<String>) -> Command {
    let mut program = site!(Silent::RespawnSpawn, Command::new(real.as_path()));
    program.arg0(arg0).args(args);
    program
}

#[cfg(target_os = "macos")]
impl Confined {
    fn run(self, startup_report: StartupReporter) -> u8 {
        if terminal().is_some() {
            self.supervised(startup_report, &outlive_group_signals())
        } else {
            self.replaced(startup_report)
        }
    }

    /// Become the image.  A host file is `execve`d, closing the
    /// close-on-exec report, which the parent reads as its start.  A bundled
    /// tool runs here once the report is closed; an `execve` of its own keeps
    /// this pid, which the parent waits on.
    fn replaced(self, startup_report: StartupReporter) -> u8 {
        match self.image {
            ProgramImage::File { real, arg0 } => {
                let mut program = program(&real, &arg0, self.args);
                let replaced: io::Result<std::convert::Infallible> =
                    crate::process::spawn_lock::while_text_busy(|| {
                        Err(site!(Silent::RespawnExec, &mut program => exec()))
                    });
                let Err(e) = replaced;
                startup_report.unstarted(&e, LaunchImageSubject::File(shown(real.as_path())));
                UNSTARTED
            }
            ProgramImage::Tool(tool) => {
                drop(startup_report);
                serve(&tool, self.args)
            }
        }
    }
}

/// Classify only a failure of the image's `execve` as a program failure.
#[derive(Debug)]
enum ExecFailure {
    /// The `execve` of the program's own file failed.
    Program(io::Error),
    /// ral's own: a fork, or the child's setup before it became the program.
    Ours(LaunchFailure),
}

#[cfg(target_os = "linux")]
impl Confined {
    /// A kept launch starts only after the parent holds its group.
    fn run(self, mut startup_report: StartupReporter) -> u8 {
        let caught = outlive_group_signals();
        if self.ownership == Ownership::Kept
            && let Err(why) = startup_report.hand_over_group()
        {
            startup_report.refused(why);
            return UNSTARTED;
        }
        self.supervised(startup_report, &caught)
    }
}

impl Confined {
    /// Start the image and outlive it.
    fn supervised(self, startup_report: StartupReporter, caught: &[c_int]) -> u8 {
        let supervisor = rustix::process::getpid();
        let subject = match &self.image {
            ProgramImage::File { real, .. } => LaunchImageSubject::File(shown(real.as_path())),
            ProgramImage::Tool(tool) => LaunchImageSubject::Bundled(tool.clone()),
        };
        let (startup_report, started) =
            start(self.image, self.args, caught, supervisor, startup_report);
        match started {
            Ok(pid) => supervise(startup_report, pid),
            Err(ExecFailure::Program(e)) => {
                startup_report.unstarted(&e, subject);
                UNSTARTED
            }
            Err(ExecFailure::Ours(why)) => {
                startup_report.refused(why);
                UNSTARTED
            }
        }
    }
}

/// The supervisor retains the startup reporter across either kind of spawn.
fn start(
    image: ProgramImage,
    args: Vec<String>,
    caught: &[c_int],
    supervisor: Pid,
    startup_report: StartupReporter,
) -> (StartupReporter, Result<Pid, ExecFailure>) {
    match image {
        ProgramImage::File { real, arg0 } => {
            (startup_report, start_file(&real, &arg0, args, supervisor))
        }
        ProgramImage::Tool(tool) => start_tool(&tool, args, caught, supervisor, startup_report),
    }
}

/// The setup pipe carries zero on success or the setup errno on failure.
enum SetupStatus {
    Ready,
    Failed(io::Error),
    /// No complete setup word was received.
    Silent,
}

impl SetupStatus {
    fn heard(mut hears: impl Read) -> Self {
        let mut word = [0; 4];
        match hears
            .read_exact(&mut word)
            .map(|()| i32::from_ne_bytes(word))
        {
            Err(_) => Self::Silent,
            Ok(0) => Self::Ready,
            Ok(errno) => Self::Failed(io::Error::from_raw_os_error(errno)),
        }
    }

    /// Async-signal-safe for the forked child.
    fn tell(tells: &impl AsFd, setup: &io::Result<()>) {
        let errno = setup
            .as_ref()
            .err()
            .map_or(0, |e| e.raw_os_error().unwrap_or(libc::EIO));
        let _ = rustix::io::write(tells, &errno.to_ne_bytes());
    }
}

/// Before `execve`, the child arms its parent-death signal and reports setup.
fn start_file(
    real: &RealPath,
    arg0: &Path,
    args: Vec<String>,
    supervisor: Pid,
) -> Result<Pid, ExecFailure> {
    let subject = LaunchImageSubject::File(shown(real.as_path()));
    let ours = |cause| ExecFailure::Ours(LaunchFailure::Launcher(cause));
    let (hears, tells) = crate::process::cloexec_pipe().map_err(|e| {
        ours(LauncherFailure::ChildPipe {
            subject: subject.clone(),
            cause: OsFailure::from(&e),
        })
    })?;
    let mut program = program(real, arg0, args);
    // SAFETY: `die_with` and the write make only async-signal-safe syscalls.
    unsafe {
        program.pre_exec(move || {
            let setup = die_with(supervisor);
            SetupStatus::tell(&tells, &setup);
            setup
        });
    }
    let spawned = crate::process::spawn(&mut program);
    // The hook's writer goes with the program, so the pipe ends with the child.
    drop(program);
    spawned
        .map(|child| Pid::from_child(&child))
        .map_err(|e| match SetupStatus::heard(hears) {
            SetupStatus::Ready if e.raw_os_error().is_some() => ExecFailure::Program(e),
            SetupStatus::Ready => ours(LauncherFailure::NonNativeExecError {
                subject: subject.clone(),
                cause: Box::new(crate::io::failure(&e)),
            }),
            SetupStatus::Failed(setup) => ours(LauncherFailure::ChildSetup {
                subject: subject.clone(),
                cause: OsFailure::from(&setup),
            }),
            SetupStatus::Silent => ours(LauncherFailure::SpawnBeforeSetup {
                subject: subject.clone(),
                cause: OsFailure::from(&e),
            }),
        })
}

/// Fork the bundled tool and report setup separately from its exit.
fn start_tool(
    tool: &str,
    args: Vec<String>,
    caught: &[c_int],
    supervisor: Pid,
    startup_report: StartupReporter,
) -> (StartupReporter, Result<Pid, ExecFailure>) {
    let subject = LaunchImageSubject::Bundled(tool.to_owned());
    let ours = |cause| ExecFailure::Ours(LaunchFailure::Launcher(cause));
    let (hears, tells) = match crate::process::cloexec_pipe() {
        Ok(pipe) => pipe,
        Err(e) => {
            return (
                startup_report,
                Err(ours(LauncherFailure::ChildPipe {
                    subject,
                    cause: OsFailure::from(&e),
                })),
            );
        }
    };
    // SAFETY: the warrant role starts no thread, so the child may run
    // anything.
    match unsafe { crate::process::fork() } {
        Ok(crate::process::Forked::Child) => {
            drop((startup_report, hears));
            tool_child(tool, args, caught, supervisor, tells)
        }
        Ok(crate::process::Forked::Parent(pid)) => {
            drop(tells);
            let started = match SetupStatus::heard(hears) {
                SetupStatus::Ready => Ok(pid),
                SetupStatus::Failed(e) => Err(ours(LauncherFailure::ChildSetup {
                    subject,
                    cause: OsFailure::from(&e),
                })),
                SetupStatus::Silent => Err(ours(LauncherFailure::ChildDiedBeforeSetup(subject))),
            };
            if started.is_err() {
                let _ = crate::process::reap(pid);
            }
            (startup_report, started)
        }
        Err(e) => (
            startup_report,
            Err(ours(LauncherFailure::ChildFork {
                subject,
                cause: OsFailure::from(&e),
            })),
        ),
    }
}

/// Report the program's start and exact termination, then mirror its exit.
/// `SIGKILL` of the group prevents reporting; the parent handles that silence.
fn supervise(startup_report: StartupReporter, pid: Pid) -> u8 {
    #[cfg(target_os = "macos")]
    let terminal = terminal().and_then(|terminal| terminal.try_clone_to_owned().ok());
    // Release the supervisor's stream copies without closing its report socket.
    for fd in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        // SAFETY: the warrant role is single-threaded, owns no Rust handles for
        // stdio, and never uses it again. Linux releases even an interrupted
        // close's descriptor: do not retry, or close a reused number.
        unsafe { libc::close(fd) };
    }
    // Its last write to the terminal may be from the background.
    for signal in [libc::SIGPIPE, libc::SIGTTOU] {
        let _ = crate::process::install(signal, crate::process::Disposition::Ignore);
    }
    PROGRAM.store(pid.as_raw_pid(), Ordering::Relaxed);
    let exit_report = startup_report.started(pid);
    let Ok(ended) = crate::process::reap(pid) else {
        // Unreachable: the program is this process's own child.
        return UNSTARTED;
    };
    // At once: on macOS ral kills the program of a supervisor that died untold.
    exit_report.ended(ended);
    // XNU takes the terminal with this process, once its output is taken. Whoever
    // takes the NUL has looked since the drain, and so at all that is unread.
    #[cfg(target_os = "macos")]
    if let Some(terminal) = terminal {
        use rustix::termios;
        // As XNU does at the exit, before it waits: who writes on would hold ral up.
        if let Ok(front) = termios::tcgetpgrp(&terminal) {
            let _ = rustix::process::kill_process_group(front, rustix::process::Signal::HUP);
        }
        // A Ctrl-S would hold it, and ral with it.
        let _ = termios::tcflow(&terminal, termios::Action::OOn);
        let _ = crate::io::terminal::leave_line_mode(&terminal);
        let _ = termios::tcdrain(&terminal);
        let _ = rustix::io::write(&terminal, b"\0");
    }
    crate::process::WaitOutcome::from_exit_status(ended).code()
}

/// Report setup and run the tool in the child. A panic must exit the child
/// without unwinding into trampoline frames.
fn tool_child(
    tool: &str,
    args: Vec<String>,
    caught: &[c_int],
    supervisor: Pid,
    tells: os_pipe::PipeWriter,
) -> ! {
    use std::io::Write;
    let setup = begin(caught, supervisor);
    SetupStatus::tell(&tells, &setup);
    drop(tells);
    if setup.is_err() {
        leave(UNSTARTED);
    }
    // 101: `std`'s exit for a panicking `main`.
    let code = std::panic::catch_unwind(move || serve(tool, args)).unwrap_or(101);
    let _ = (std::io::stdout().flush(), std::io::stderr().flush());
    leave(code)
}

/// Begin as a spawned program begins: no signal blocked, each one `caught`
/// here at its default, and death with `supervisor`.
fn begin(caught: &[c_int], supervisor: Pid) -> io::Result<()> {
    for &signal in caught {
        crate::process::install(signal, crate::process::Disposition::Default)?;
    }
    nix::sys::signal::SigSet::empty().thread_set_mask()?;
    die_with(supervisor)
}

/// Exit at once, running no atexit hook over the trampoline's state.
fn leave(code: u8) -> ! {
    // SAFETY: `_exit` only ends this process.
    unsafe { libc::_exit(i32::from(code)) }
}

/// Be killed when `supervisor`, this process's parent, dies. macOS has no such
/// signal: there ral kills the program (`ReportReader::amend`).
fn die_with(supervisor: Pid) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))?;
    // A supervisor gone before the prctl leaves no death to hear.
    if rustix::process::getppid() != Some(supervisor) {
        return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
    }
    Ok(())
}

static PROGRAM: AtomicI32 = AtomicI32::new(0);

/// Tell a program that left the group, and any of a `SIGHUP`, which a closed terminal
/// sends its session's leader alone. Only this thread reaps, so the peek pins the pid.
extern "C" fn heard(signal: c_int) {
    use rustix::process::{WaitId, WaitIdOptions as Wait, getpgid, getpgrp, waitid};
    let errno = nix::errno::Errno::last_raw();
    let peek = Wait::EXITED | Wait::NOHANG | Wait::NOWAIT;
    if let Some(program) = Pid::from_raw(PROGRAM.load(Ordering::Relaxed))
        && waitid(WaitId::Pid(program), peek).is_ok()
        && let Ok(group) = getpgid(Some(program))
        && (signal == libc::SIGHUP || group != getpgrp())
    {
        let pid = program.as_raw_pid();
        // SAFETY: integer arguments.
        unsafe { libc::kill(if group == program { -pid } else { pid }, signal) };
    }
    nix::errno::Errno::set_raw(errno);
}

/// A handler for each group signal not ignored, which resets to its
/// default at the program's `execve`; a signal ignored stays so, for the
/// program to inherit.  The signals given the handler.
fn outlive_group_signals() -> Vec<c_int> {
    [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT]
        .into_iter()
        .filter(|&signal| {
            !crate::process::signal::ignored(signal)
                && crate::process::signal::catch(signal, heard).is_ok()
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    /// Argument validation precedes access to any descriptor.
    #[test]
    fn a_warrant_flag_naming_no_slot_runs_nothing() {
        for args in [
            &[][..],
            &["sh"],
            &["101"],
            &["97", "101"],
            &["101", "101"],
            &["+101", "102"],
            &["0101", "102"],
            &["101", "sh"],
            &["101", "102", "sh"],
            &["101", "102", "103", "104"],
        ] {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            assert_eq!(serve_warrant(&args), UNSTARTED, "{args:?}");
        }
    }

    #[test]
    fn a_malformed_standalone_warrant_prints_its_explanation_then_intrinsic_advice_once() {
        const HELPER: &str = "RAL_MALFORMED_WARRANT_TEST";
        if std::env::var_os(HELPER).is_some() {
            assert_eq!(serve_warrant(&[]), UNSTARTED);
            return;
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "authority::sandbox::warrant::trampoline::tests::a_malformed_standalone_warrant_prints_its_explanation_then_intrinsic_advice_once", "--nocapture"])
            .env(HELPER, "1")
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = crate::process::spawn(&mut command)
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "ral: --warrant descriptor-argument count is 0; expected 2 (warrant and report), or 5 under a Linux envelope\nhint: --warrant is how ral starts its own confined children, never a command to run by hand.\n"
        );
    }

    /// A pid no process has: a child asked to die with it finds its parent
    /// is another.
    #[cfg(target_os = "linux")]
    fn a_stranger() -> Pid {
        Pid::from_raw(i32::MAX).expect("a positive pid")
    }

    #[cfg(target_os = "linux")]
    fn startup_reporter() -> StartupReporter {
        let (ours, _theirs) = crate::process::cloexec_socketpair().expect("socketpair");
        StartupReporter::new(ours.into()).expect("a socket")
    }

    #[cfg(target_os = "linux")]
    fn file(path: &str) -> (RealPath, std::path::PathBuf) {
        (RealPath::unwalked_for_test(path), path.into())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn setup_status_is_ready_failed_or_silent() {
        let word = |errno: i32| errno.to_ne_bytes();
        assert!(matches!(
            SetupStatus::heard(&word(0)[..]),
            SetupStatus::Ready
        ));
        assert!(matches!(
            SetupStatus::heard(&word(libc::EAGAIN)[..]),
            SetupStatus::Failed(e) if e.raw_os_error() == Some(libc::EAGAIN)
        ));
        assert!(matches!(SetupStatus::heard(&[][..]), SetupStatus::Silent));
        assert!(matches!(
            SetupStatus::heard(&word(0)[..2]),
            SetupStatus::Silent
        ));
    }

    /// Only the file's own `execve` failing is the program's failure.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_whose_execve_fails_is_the_programs_failure() {
        let (real, arg0) = file("/ral/no/such/program");
        let me = rustix::process::getpid();
        let started = start_file(&real, &arg0, Vec::new(), me);
        assert!(
            matches!(&started, Err(ExecFailure::Program(e)) if e.kind() == io::ErrorKind::NotFound),
            "{started:?}"
        );
    }

    /// A file whose child cannot die with its supervisor never reaches its
    /// `execve`: that is ral's failure, though the file is runnable.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_that_cannot_die_with_its_supervisor_is_ours_not_the_programs() {
        let (real, arg0) = file("/bin/sh");
        let started = start_file(&real, &arg0, Vec::new(), a_stranger());
        assert!(
            matches!(
                &started,
                Err(ExecFailure::Ours(LaunchFailure::Launcher(
                    LauncherFailure::ChildSetup { .. }
                )))
            ),
            "{started:?}"
        );
    }

    /// Report a bundled tool's setup failure before it runs, distinct from exit 126.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_tool_that_cannot_begin_is_refused_not_exited() {
        let (_, started) = start_tool("true", Vec::new(), &[], a_stranger(), startup_reporter());
        assert!(
            matches!(
                &started,
                Err(ExecFailure::Ours(LaunchFailure::Launcher(
                    LauncherFailure::ChildSetup { .. }
                )))
            ),
            "{started:?}"
        );
    }
}
