//! Process launch preparation and startup. Release child-only descriptors
//! before waiting for a payload report.

use crate::data::datum::Datum;
use crate::environ::ChildEnv;
use crate::error::Error;
use crate::fact::{LaunchFailure, PrepareCause, PrepareFailure, PrepareStep};
#[cfg(unix)]
use crate::fact::{LauncherFailure, LauncherRole, OsFailure};
use crate::process::{GroupHandle, LeaderGroup, Pgid};
#[cfg(unix)]
pub(crate) mod setup;
#[cfg(unix)]
use crate::process::site::Audited;
#[cfg(unix)]
use crate::site::site;
use std::ffi::OsStr;
#[cfg(unix)]
use std::path::Path;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_args;
#[cfg(windows)]
pub use windows::in_sandbox;
#[cfg(windows)]
pub(crate) use windows::{Launch, PathSandbox, Pin, RawChild};

#[cfg(unix)]
pub(crate) struct Launch {
    cmd: std::process::Command,
    pub(super) setup: ChildSetup,
    /// Owned until a spawn hands it on.
    domain: Option<crate::process::domain::Domain>,
    launcher: Option<Launcher>,
    evidence: Option<setup::Evidence>,
}

/// A confined launch starts this wrapper first. Its `role` identifies startup
/// failures, and its trampoline reports placement.
#[cfg(unix)]
struct Launcher {
    role: LauncherRole,
    report: crate::process::report::Report,
    /// Stderr reserved for diagnostics from the wrapper.
    #[cfg(target_os = "linux")]
    diagnostics: Option<std::fs::File>,
    /// A kept wrapper transfers the payload group before startup.
    #[cfg(target_os = "linux")]
    hands_over: bool,
}

#[cfg(unix)]
impl Launcher {
    /// Close the parent's writer and read the startup report. Store the
    /// transferred group in `payload` before acknowledgement so later failures
    /// can kill it.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            unused_mut,
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            reason = "group transfer is Linux-only"
        )
    )]
    fn heard(
        self,
        scope: &crate::process::Scope,
        payload: &mut Option<GroupHandle>,
    ) -> Result<Option<(crate::process::report::ReportReader, u32)>, Unstarted> {
        let Self {
            role,
            report,
            #[cfg(target_os = "linux")]
            diagnostics,
            #[cfg(target_os = "linux")]
            hands_over,
        } = self;
        let gone = || {
            #[cfg(target_os = "linux")]
            if let Some(file) = &diagnostics {
                return vanished(role, wrapper::read_diagnostics(file));
            }
            vanished(role, None)
        };
        let mut reader = report.forked();
        #[cfg(target_os = "linux")]
        if hands_over {
            *payload = Some(GroupHandle::payload(reader.group(scope, gone)?));
            reader.acknowledge(scope)?;
        }
        reader.first(scope, gone)
    }
}

/// Child setup steps prepared in the parent for use between fork and exec.
#[cfg(unix)]
#[derive(Default)]
pub(super) struct ChildSetup {
    stderr_to_stdout: bool,
    #[cfg(target_os = "linux")]
    streams: Option<WrapperStdio>,
    pub(super) session_limits: crate::process::ChildLimits,
    pub(super) grant_limits: Option<crate::process::limits::GrantLimits>,
    #[cfg(seccomp)]
    guest_jail: Option<crate::process::jail::linux::Entry>,
}

#[cfg(unix)]
impl ChildSetup {
    /// Install setup after the incoming descriptor handoff and before placement,
    /// signal reset and the exec marker. The hook owns its descriptors.
    fn install(self, cmd: &mut std::process::Command, evidence: &mut setup::Evidence) {
        use std::os::unix::process::CommandExt;
        let Self {
            stderr_to_stdout,
            #[cfg(target_os = "linux")]
            streams,
            session_limits,
            grant_limits,
            #[cfg(seccomp)]
            guest_jail,
        } = self;
        let merge = evidence.check(setup::Context::Prepare(PrepareStep::MergeStderr));
        #[cfg(target_os = "linux")]
        let capture = evidence.check(setup::Context::Prepare(PrepareStep::CapturePayloadStreams));
        let session = crate::process::ChildLimits::checks(evidence);
        let grant = crate::process::limits::GrantLimits::checks(evidence);
        #[cfg(seccomp)]
        let jail_checks = guest_jail.as_ref().map(|jail| jail.checks(evidence));
        // SAFETY: resources are prepared before fork; the hook uses only
        // async-signal-safe operations after std installs stdio. Merge before
        // capture, capture before RLIMIT_NOFILE, grant limits after session limits.
        unsafe {
            cmd.pre_exec(move || {
                if stderr_to_stdout && libc::dup2(1, 2) < 0 {
                    return merge.run(Err(std::io::Error::last_os_error()));
                }
                #[cfg(target_os = "linux")]
                if let Some(streams) = &streams {
                    capture.run(streams.capture())?;
                }
                session_limits.apply_checked(&session)?;
                if let Some(limits) = grant_limits {
                    limits.apply_checked(&grant)?;
                }
                #[cfg(seccomp)]
                if let Some((jail, checks)) = guest_jail.as_ref().zip(jail_checks.as_ref()) {
                    return jail.enter_checked(checks);
                }
                #[cfg(target_os = "linux")]
                crate::process::root::leave()?;
                Ok(())
            });
        }
    }
}

#[cfg(target_os = "linux")]
mod wrapper;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use wrapper::StandIn;
#[cfg(target_os = "linux")]
pub(crate) use wrapper::{WrappedLaunch, WrapperStdio};

mod landing;

/// Whether session teardown owns the child. A Linux wrapper transfers only
/// a kept payload's group; a surrendered child joins a cgroup outside the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum)]
pub(crate) enum Ownership {
    Kept,
    #[cfg(unix)]
    Surrendered,
}

/// Why a launch returned no child: the program's own failure to become a
/// process, a refused launch step (possibly after the program ran), or the
/// run's stop before the child existed or while a confined launch waited
/// to hear its program start. Any child created is torn down before return.
#[derive(Debug)]
pub(crate) enum Unstarted {
    Program(std::io::Error),
    Refused(Error),
    Stopped(crate::process::Cancellation),
}

impl From<Error> for Unstarted {
    fn from(refusal: Error) -> Self {
        Self::Refused(refusal)
    }
}

impl From<crate::process::Cancellation> for Unstarted {
    fn from(stop: crate::process::Cancellation) -> Self {
        Self::Stopped(stop)
    }
}

/// A child created, its domain, and `H`, what is left to hear of it.
type Created<H> = Result<
    (
        crate::process::ChildHandle,
        Option<crate::process::domain::Domain>,
        H,
    ),
    Unstarted,
>;

/// A child born, and where it landed.
pub(crate) struct Spawned<G> {
    pub(crate) child: crate::process::ChildHandle,
    pub(crate) group: G,
    pub(crate) terminal: crate::process::TerminalGuard,
    /// The guest command domain, whatever `apply_guest_jail` staged.
    pub(crate) domain: Option<crate::process::domain::Domain>,
}

pub(crate) enum StdioSpec {
    Inherit,
    Null,
    #[cfg(test)]
    Piped,
    Owned(OwnedStdio),
}

#[cfg(unix)]
type OwnedStdio = std::os::fd::OwnedFd;
#[cfg(windows)]
type OwnedStdio = std::os::windows::io::OwnedHandle;

impl StdioSpec {
    /// The descriptor that the child gets, if there is one: `inherited`, or its own.
    #[cfg(unix)]
    pub(crate) fn fd<'a>(
        &'a self,
        inherited: std::os::fd::BorrowedFd<'a>,
    ) -> Option<std::os::fd::BorrowedFd<'a>> {
        use std::os::fd::AsFd;
        match self {
            Self::Inherit => Some(inherited),
            Self::Owned(fd) => Some(fd.as_fd()),
            Self::Null => None,
            #[cfg(test)]
            Self::Piped => None,
        }
    }

    #[cfg(unix)]
    fn into_stdio(self) -> std::process::Stdio {
        match self {
            Self::Inherit => std::process::Stdio::inherit(),
            Self::Null => std::process::Stdio::null(),
            #[cfg(test)]
            Self::Piped => std::process::Stdio::piped(),
            Self::Owned(fd) => fd.into(),
        }
    }

    /// The child's fd becomes this one; a pipe end or file converts as is.
    pub(crate) fn from_owned(owned: impl Into<OwnedStdio>) -> Self {
        Self::Owned(owned.into())
    }
}

impl Launch {
    /// Apply the cwd and environment prepared by
    /// [`EnvVars::for_child`](crate::environ::EnvVars::for_child): set the cwd,
    /// remove unset variables, then install assignments. A launcher runs before
    /// the confinement, so it gets no variable: its warrant holds the program's.
    pub(crate) fn situate(&mut self, env: &ChildEnv<'_>) -> Result<&mut Self, Error> {
        self.current_dir(env.cwd().as_path());
        passable(env)?;
        #[cfg(unix)]
        if self.launcher.is_some() {
            return Ok(self.without_env());
        }
        for key in env.unset() {
            self.env_remove(key);
        }
        for (key, value) in env.set() {
            self.env(key, value);
        }
        Ok(self)
    }
}

#[cfg(unix)]
impl Launch {
    /// [`situate`](Self::situate) for a launch that takes nothing from the
    /// script: `env` is all of its environment, and it starts in `/`.
    #[cfg(seccomp)]
    pub(crate) fn seclude<'a>(
        &mut self,
        env: impl IntoIterator<Item = (&'a str, std::ffi::OsString)>,
    ) -> &mut Self {
        self.cmd.env_clear().envs(env);
        self.current_dir("/".as_ref())
    }

    /// Give a process of ral's own, which needs none, no variable.
    pub(crate) fn without_env(&mut self) -> &mut Self {
        self.cmd.env_clear();
        self
    }

    pub fn new(program: impl AsRef<OsStr>) -> Self {
        let cmd = site!(Audited::ProcessLaunch, std::process::Command::new(program));
        Self::from_command(cmd)
    }

    /// Adopt an existing `Command`. Configure stdio, redirections and limits
    /// on the returned `Launch`. Existing hooks precede [`ChildSetup::install`].
    pub fn from_command(cmd: std::process::Command) -> Self {
        Self {
            cmd,
            setup: ChildSetup::default(),
            domain: None,
            launcher: None,
            evidence: None,
        }
    }

    pub(crate) fn with_setup_evidence(mut self, evidence: setup::Evidence) -> Self {
        self.evidence = Some(evidence);
        self
    }

    /// Adopt the trampoline's command and its report together.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn trampolined(
        cmd: std::process::Command,
        report: crate::process::report::Report,
    ) -> Self {
        Self {
            launcher: Some(Launcher {
                role: LauncherRole::RalTrampoline,
                report,
                #[cfg(target_os = "linux")]
                diagnostics: None,
                #[cfg(target_os = "linux")]
                hands_over: false,
            }),
            ..Self::from_command(cmd)
        }
    }

    pub(crate) fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.arg(arg);
        self
    }

    /// `argv[0]`, which need not name the program run.
    pub(crate) fn arg0(&mut self, arg0: impl AsRef<OsStr>) -> &mut Self {
        use std::os::unix::process::CommandExt;
        self.cmd.arg0(arg0);
        self
    }

    pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.cmd.args(args);
        self
    }

    fn env(&mut self, key: impl AsRef<OsStr>, val: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.env(key, val);
        self
    }

    fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.env_remove(key);
        self
    }

    fn current_dir(&mut self, dir: &Path) -> &mut Self {
        self.cmd.current_dir(dir);
        self
    }

    pub fn stdin(&mut self, stdio: StdioSpec) -> &mut Self {
        self.cmd.stdin(stdio.into_stdio());
        self
    }

    pub fn stdout(&mut self, stdio: StdioSpec) -> &mut Self {
        self.cmd.stdout(stdio.into_stdio());
        self
    }

    pub fn stderr(&mut self, stdio: StdioSpec) -> &mut Self {
        self.cmd.stderr(stdio.into_stdio());
        self
    }

    pub(crate) fn dup_stdout_to_stderr(&mut self) {
        self.setup.stderr_to_stdout = true;
    }

    /// Admit `command`, the line as typed, to the cgroup `ownership` picks
    /// and prepare confinement, without installing child actions.
    ///
    /// # Errors
    /// Admission, or a budget's write.
    #[cfg(seccomp)]
    pub(crate) fn apply_guest_jail(
        &mut self,
        jail: crate::process::jail::GuestJail,
        identity: crate::process::jail::Identity,
        ownership: Ownership,
        network: crate::process::jail::Network,
        deny: &'static crate::process::seccomp::Programs,
        command: String,
    ) -> Result<(), Error> {
        let (domain, entry) = crate::process::jail::linux::Entry::prepare(
            jail,
            identity,
            ownership,
            network,
            deny,
            self.launcher.is_none(),
            command,
        )?;
        self.domain = domain;
        self.setup.guest_jail = Some(entry);
        Ok(())
    }

    /// The command with its setup installed, and its domain, for a test
    /// that probes the child after that setup.
    #[cfg(all(test, seccomp))]
    pub(super) fn installed(
        self,
    ) -> (
        std::process::Command,
        Option<crate::process::domain::Domain>,
    ) {
        let Self {
            mut cmd,
            setup,
            domain,
            ..
        } = self;
        let mut evidence = setup::Evidence::new().expect("test setup evidence");
        setup.install(&mut cmd, &mut evidence);
        use std::os::unix::process::CommandExt;
        // SAFETY: retain the reader through earlier hooks, without child-side work.
        unsafe {
            cmd.pre_exec(move || {
                let _ = &evidence;
                Ok(())
            });
        }
        (cmd, domain)
    }

    /// Fork under `step`: the child, its domain, and what is left to hear of
    /// it, the launcher's first word where one runs in the program's place.
    /// A child not created abandons the domain.
    fn create(
        self,
        step: &crate::process::group::Step,
        scope: &crate::process::Scope,
    ) -> Created<impl FnOnce(&mut UnplacedChild<'_>) -> Result<(), Unstarted>> {
        let Self {
            mut cmd,
            setup,
            domain,
            launcher,
            evidence,
        } = self;
        let forked = scope.poll().map_err(Unstarted::from).and_then(|()| {
            let mut evidence = evidence
                .map_or_else(setup::Evidence::new, Ok)
                .map_err(|e| prepare_io(PrepareStep::ReadinessMark, &e))?;
            setup.install(&mut cmd, &mut evidence);
            fork(cmd, launcher.as_ref(), evidence, |cmd, evidence| {
                crate::process::group::spawn_with_evidence(cmd, step, evidence)
            })
        });
        let child = match forked {
            Ok(child) => child,
            Err(why) => {
                if let Some(domain) = domain {
                    domain.abandon();
                }
                return Err(why);
            }
        };
        let hear = move |unlanded: &mut UnplacedChild<'_>| {
            let Some(launcher) = launcher else {
                return Ok(());
            };
            unlanded.child.supervisor = launcher.heard(scope, &mut unlanded.payload)?;
            Ok(())
        };
        Ok((crate::process::ChildHandle::from_std(child), domain, hear))
    }

    /// Double-fork a survivor in its own session and return its pid if known.
    /// Point all three standard streams at endpoints that outlive this process.
    /// Under a guest jail the survivor joins `detached` and its limits; this
    /// launch has no teardown authority over it.
    ///
    /// # Errors
    /// [`Unstarted`], as for [`Self::spawn`], but the survivor is never
    /// killed; a survivor whose pid is lost is `Survivor::Unnamed`.
    pub(crate) fn spawn_detached(
        self,
        scope: &crate::process::Scope,
    ) -> Result<crate::process::group::Survivor, Unstarted> {
        scope.poll()?;
        let Self {
            mut cmd,
            setup,
            domain,
            launcher,
            evidence,
        } = self;
        assert!(
            domain.is_none(),
            "a detached launch must not own a domain: its drop would kill the survivor"
        );
        let mut evidence = evidence
            .map_or_else(setup::Evidence::new, Ok)
            .map_err(|e| prepare_io(PrepareStep::DetachedHandshake, &e))?;
        setup.install(&mut cmd, &mut evidence);
        let survivor = fork(
            cmd,
            launcher.as_ref(),
            evidence,
            crate::process::group::spawn_detached_with_evidence,
        )?;
        if let Some(launcher) = launcher {
            launcher.heard(scope, &mut None)?;
        }
        Ok(survivor)
    }

    /// The command, for a test that reads its argv.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn command(&self) -> &std::process::Command {
        &self.cmd
    }

    /// Run to the end, for a test: the streams, and the ending as the
    /// reaper hands it to every waiter.
    #[cfg(test)]
    pub(crate) fn output(mut self) -> Result<std::process::Output, Unstarted> {
        self.stdout(StdioSpec::Piped).stderr(StdioSpec::Piped);
        let unstopped = crate::process::SessionScope::default().child();
        Ok(output(
            self.spawn(crate::process::Placement::inherit(), &unstopped)?,
        ))
    }
}

#[cfg(all(test, unix))]
fn output(spawned: Spawned<crate::process::Group>) -> std::process::Output {
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    let Spawned { mut child, .. } = spawned;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let (stdout, stderr) = (drain(child.take_stdout()), drain(child.take_stderr()));
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = child.into_watch(tx, std::convert::identity);
    let outcome = rx.recv().expect("the reaper reports every watched exit");
    let _ = watch.reap();
    let raw = match outcome {
        crate::process::WaitOutcome::Exited(code) => code << 8,
        crate::process::WaitOutcome::Signaled(signal) => signal.number(),
    };
    std::process::Output {
        status: std::process::ExitStatus::from_raw(raw),
        stdout: stdout.join().expect("the stdout drain"),
        stderr: stderr.join().expect("the stderr drain"),
    }
}

/// Fork and release the parent's child-only descriptors before reading
/// the report. Attribute an `execve` failure to the image being executed:
/// a failed wrapper exec refuses the launch.
#[cfg(unix)]
fn fork<T>(
    mut cmd: std::process::Command,
    launcher: Option<&Launcher>,
    evidence: setup::Evidence,
    spawn: impl FnOnce(
        &mut std::process::Command,
        &mut setup::Evidence,
    ) -> Result<T, crate::process::SpawnError>,
) -> Result<T, Unstarted> {
    use crate::process::SpawnError::{Exec, Prepare, Setup};
    crate::process::ensure_installed().map_err(|e| {
        Unstarted::Refused(Error::io(
            crate::fact::IoOperation::StartThread,
            crate::fact::IoSubject::Thread("child reaper".into()),
            &e,
        ))
    })?;
    let mut evidence = evidence;
    let forked = spawn(&mut cmd, &mut evidence);
    let subject = crate::fact::LaunchImageSubject::File(crate::path::shown(cmd.get_program()));
    drop(cmd);
    forked.map_err(|error| match (error, launcher) {
        (Prepare(error), _) => {
            Unstarted::Refused(refused(evidence.reported_failure().unwrap_or_else(|| {
                LaunchFailure::Launcher(match error.raw_os_error() {
                    Some(_) => LauncherFailure::SpawnBeforeSetup {
                        subject,
                        cause: OsFailure::from(&error),
                    },
                    None => LauncherFailure::NonNativeExecError {
                        subject,
                        cause: Box::new(crate::io::failure(&error)),
                    },
                })
            })))
        }
        (Setup(failure), _) => Unstarted::Refused(refused(failure)),
        (Exec(error), None) => Unstarted::Program(error),
        (Exec(error), Some(launcher)) => {
            Unstarted::Refused(refused(LaunchFailure::Launcher(LauncherFailure::Exec {
                launcher: launcher.role,
                cause: OsFailure::from(&error),
            })))
        }
    })
}

#[cfg(unix)]
fn vanished(launcher: LauncherRole, stderr: Option<String>) -> Error {
    refused(LaunchFailure::Launcher(LauncherFailure::DiedBeforeReport {
        launcher,
        stderr,
    }))
}

/// Refuse `text` if it holds a NUL: no process byte string can.
pub(crate) fn nul_free(text: &OsStr, step: PrepareStep) -> Result<(), Error> {
    if text.as_encoded_bytes().contains(&0) {
        Err(refused(LaunchFailure::Prepare(PrepareFailure {
            step,
            cause: PrepareCause::Invalid(crate::fact::PrepareInvalid::Nul),
        })))
    } else {
        Ok(())
    }
}

/// Whether a child can be given `env`'s assignments: in its block a name ends
/// at the first `=`, and an entry at a NUL.
pub(crate) fn passable(env: &ChildEnv<'_>) -> Result<(), Error> {
    for (key, value) in env.set() {
        let name = || crate::text::quote_native(key);
        nul_free(key, PrepareStep::EnvironmentKey(name()))?;
        nul_free(value, PrepareStep::EnvironmentValue(name()))?;
        if key.is_empty() || key.as_encoded_bytes().contains(&b'=') {
            return Err(refused(LaunchFailure::Prepare(PrepareFailure {
                step: PrepareStep::EnvironmentKey(name()),
                cause: PrepareCause::Invalid(crate::fact::PrepareInvalid::VariableName),
            })));
        }
    }
    Ok(())
}

pub(crate) fn refused(failure: LaunchFailure) -> Error {
    Error::new(failure)
}

pub(crate) fn prepare_io(step: PrepareStep, error: &std::io::Error) -> Error {
    refused(LaunchFailure::Prepare(PrepareFailure {
        step,
        cause: PrepareCause::Io(Box::new(crate::io::failure(error))),
    }))
}

/// A refused terminal handover to a pipeline anchor's group.
pub(crate) fn handover_refused(leader: LeaderGroup<'_>, error: &std::io::Error) -> Error {
    prepare_io(
        PrepareStep::TerminalToGroup(u64::from(leader.label().as_raw().unsigned_abs()).into()),
        error,
    )
}

/// A child pending placement. On failure, kill its groups before killing
/// and reaping it. Until reap, the child pins the group it leads.
struct UnplacedChild<'a> {
    child: &'a mut crate::process::ChildHandle,
    /// Whether the child leads a fresh group.
    led: bool,
    /// The payload group transferred by a kept wrapper.
    payload: Option<GroupHandle>,
}

impl UnplacedChild<'_> {
    /// Landed: the child and its groups are their collector's from here.
    /// Only this clone of the payload's handle goes; `land` took another.
    fn landed(self) {
        let mut landed = std::mem::ManuallyDrop::new(self);
        landed.payload = None;
    }
}

impl Drop for UnplacedChild<'_> {
    fn drop(&mut self) {
        if let Some(payload) = &self.payload {
            payload.kill();
        }
        if self.led {
            #[cfg(unix)]
            self.child.leader_group().kill();
            #[cfg(windows)]
            if let Some(job) = self.child.group() {
                job.kill();
            }
        }
        let _ = self.child.kill();
        let _ = self.child.reap();
    }
}

impl Launch {
    /// On failure, reap the child before releasing `request` and the domain.
    fn born<R, G>(
        self,
        step: &crate::process::group::Step,
        request: R,
        scope: &crate::process::Scope,
        land: impl FnOnce(R, Pgid, Option<GroupHandle>) -> (G, crate::process::TerminalGuard),
    ) -> Result<Spawned<G>, Unstarted> {
        // std holds an unfinished line of stdout, which the program must not write past.
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let (mut child, domain, hear) = self.create(step, scope)?;
        let mut unlanded = UnplacedChild {
            child: &mut child,
            led: step.leads(),
            payload: None,
        };
        if let Err(why) = hear(&mut unlanded) {
            drop(unlanded);
            drop(request);
            if let Some(domain) = domain {
                domain.abandon();
            }
            return Err(why);
        }
        let (group, terminal) = land(
            request,
            Pgid::of_child(unlanded.child.id()),
            unlanded.payload.clone(),
        );
        unlanded.landed();
        Ok(Spawned {
            child,
            group,
            terminal,
            domain,
        })
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod regression_tests;

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod identity_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::{Launch, Unstarted};
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::authority::policy::GrantStack;
    use crate::environ::EnvVars;
    use crate::fact::FailureCode as _;
    use crate::fact::{LaunchFailure, PrepareCause, PrepareFailure, PrepareStep};
    use crate::process::{
        CancelCause, Membership, Pgid, Placement, Scope, ScopeNode, SessionScope,
    };

    fn unstopped() -> ScopeNode {
        SessionScope::default().child()
    }

    /// The launch failure `why` was refused with.
    fn refusal(why: Option<Unstarted>) -> LaunchFailure {
        crate::test_helper::refusal(why.expect("the launch must fail"))
    }

    #[test]
    fn situate_refuses_a_nul_naming_the_key_or_the_keys_value() {
        let cwd = crate::test_helper::process_cwd();
        let quoted = |raw: &str| crate::text::quote_native(std::ffi::OsStr::new(raw));
        for (key, value, step) in [
            ("K", "a\0b", PrepareStep::EnvironmentValue(quoted("K"))),
            ("K\0", "v", PrepareStep::EnvironmentKey(quoted("K\0"))),
        ] {
            let env = EnvVars::from_pairs([(key, value)]).unwrap();
            let mut launch = Launch::new("/bin/true");
            let grants = GrantStack::root();
            let error = launch.situate(&env.for_child(&cwd, &grants)).err().unwrap();
            assert_eq!(error.failure_code(), crate::fact::OWN_FAILURE);
            assert_eq!(
                refusal(Some(Unstarted::Refused(error))),
                LaunchFailure::Prepare(PrepareFailure {
                    step,
                    cause: PrepareCause::Invalid(crate::fact::PrepareInvalid::Nul),
                })
            );
        }
    }

    #[test]
    fn a_variable_that_the_shell_sets_reaches_its_child_although_the_hosts_is_not_given() {
        const NAME: &str = "RAL_LAUNCH_TEST_HELD";
        crate::host::test_support::with_var(NAME, Some("host"), || {
            let cwd = crate::test_helper::process_cwd();
            let grants = crate::test_helper::stack([crate::test_helper::layer(Grant {
                allow: Side {
                    env: listed([]),
                    ..Side::default()
                },
                ..Grant::default()
            })]);
            for (set, had) in [(None, None), (Some("mine"), Some("mine"))] {
                let env = EnvVars::from_pairs(set.map(|value| (NAME, value))).unwrap();
                let mut launch = Launch::new("/bin/true");
                launch.situate(&env.for_child(&cwd, &grants)).unwrap();
                let mut told = launch.cmd.get_envs();
                let (_, value) = told.find(|(name, _)| *name == NAME).unwrap();
                assert_eq!(value, had.map(std::ffi::OsStr::new));
            }
        });
    }

    /// Kept or detached.
    #[test]
    fn a_failed_session_limit_reports_its_exact_subject() {
        for detached in [false, true] {
            let mut launch = Launch::new("/bin/true");
            launch.limit_session(crate::process::ChildLimits {
                open_files: Some(u64::MAX - 1),
                ..Default::default()
            });
            let why = if detached {
                launch.spawn_detached(&unstopped()).err()
            } else {
                launch.spawn(Placement::inherit(), &unstopped()).err()
            };
            assert!(matches!(
                refusal(why),
                LaunchFailure::Prepare(PrepareFailure {
                    step: PrepareStep::SessionLimit(crate::fact::SessionLimit::OpenFiles),
                    cause: PrepareCause::Io(_),
                })
            ));
        }
    }

    /// A group nobody leads: no pid reaches `i32::MAX`.
    fn nobody() -> Placement {
        Placement::Join(Membership::new(
            Pgid::from_raw(i32::MAX).expect("positive"),
            Scope::clone(&unstopped()),
        ))
    }

    #[test]
    fn stderr_merge_uses_the_final_stdout() {
        let mut launch = Launch::new("/bin/sh");
        launch.dup_stdout_to_stderr();
        launch.args(["-c", "printf OUT; printf ERR >&2"]);
        // output() supplies the streams after the merge was configured.
        let output = launch.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"OUTERR");
        assert!(output.stderr.is_empty(), "{output:?}");
    }

    #[test]
    fn grant_limits_win_even_when_configured_before_session_limits() {
        use rustix::process::{Resource, getrlimit};
        let core_bytes = getrlimit(Resource::Core).maximum.unwrap_or(1024).min(1024);
        if core_bytes == 0 {
            return; // This host already forbids core dumps; it cannot witness precedence.
        }
        let mut launch = Launch::new("/bin/sh");
        launch.args(["-c", "ulimit -Sc; ulimit -Hc"]);
        launch.limit_resources().unwrap();
        launch.limit_session(crate::process::ChildLimits {
            core_bytes: Some(core_bytes),
            ..Default::default()
        });
        let output = launch.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"0\n0\n");
    }

    #[test]
    fn detached_launches_install_the_same_merge_and_limits() {
        use crate::process::StdioSpec;
        use std::io::Read;
        let (mut reader, writer) = crate::process::cloexec_pipe().unwrap();
        let mut launch = Launch::new("/bin/sh");
        launch.args(["-c", "ulimit -n >&2"]);
        launch.limit_session(crate::process::ChildLimits {
            open_files: Some(64),
            ..Default::default()
        });
        launch.dup_stdout_to_stderr();
        launch.stdin(StdioSpec::Null);
        launch.stdout(StdioSpec::from_owned(writer));
        launch.stderr(StdioSpec::Null);
        launch.spawn_detached(&unstopped()).unwrap();
        let mut output = String::new();
        reader.read_to_string(&mut output).unwrap();
        assert_eq!(output, "64\n");
    }

    /// `program` run under a trampoline that is never told anything.
    fn confined(program: &str) -> Launch {
        let (reader, writer) = crate::process::cloexec_socketpair().expect("socketpair");
        Launch::trampolined(
            Launch::new(program).cmd,
            crate::process::report::Report::new(reader, writer.into()),
        )
    }

    /// Confinement changes whose the `execve` is, the launcher's and not the
    /// program's, never whose ral's own step is.
    #[test]
    fn ral_s_failed_step_is_refused_and_the_program_s_exec_is_its_own() {
        for launch in [Launch::new("/bin/sh"), confined("/bin/sh")] {
            let why = refusal(launch.spawn(nobody(), &unstopped()).err());
            assert!(matches!(
                &why,
                LaunchFailure::Prepare(PrepareFailure {
                    step: PrepareStep::JoinGroup(_),
                    ..
                })
            ));
            let said = why.to_string();
            assert!(said.contains("place the child in process group"), "{said}");
        }
        let missing = "ral-no-such-program-exists";
        let own = Launch::new(missing).spawn(Placement::inherit(), &unstopped());
        assert!(matches!(
            own.err(),
            Some(Unstarted::Program(e)) if e.kind() == std::io::ErrorKind::NotFound
        ));
        let launchers = confined(missing).spawn(Placement::inherit(), &unstopped());
        assert!(matches!(
            refusal(launchers.err()),
            LaunchFailure::Launcher(crate::fact::LauncherFailure::Exec { .. })
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_wrapper_leads_its_own_group() {
        let dir = tempfile::tempdir().expect("the stand-in's directory");
        let launch = super::WrappedLaunch::stand_in(
            super::StandIn::Starts,
            std::process::Stdio::null(),
            dir.path(),
        );
        let mut spawned = launch.spawn(&unstopped()).unwrap();
        let pid = Pgid::of_child(spawned.child.id()).as_pid();
        // The unreaped wrapper still owns its pid.
        let led = rustix::process::getpgid(Some(pid));
        let status = spawned.child.reap().expect("reap wrapper");
        assert!(status.success(), "{status:?}");
        assert_eq!(led, Ok(pid), "the wrapper leads its own group");
        assert!(matches!(spawned.group, crate::process::Group::Wrapped(_)));
    }

    /// A stop in force when a launch starts is the run's stop, and no child
    /// is made, confined or not.
    #[test]
    fn a_launch_started_under_a_stop_makes_no_child() {
        let stopped = unstopped();
        stopped.cancel(CancelCause::Cancelled);
        let direct = Launch::new("/bin/sh").spawn(Placement::inherit(), &stopped);
        let kept = confined("/bin/sh").spawn(Placement::inherit(), &stopped);
        let survivor = confined("/bin/sh").spawn_detached(&stopped);
        for why in [direct.err(), kept.err(), survivor.err()] {
            assert!(matches!(why, Some(Unstarted::Stopped(_))), "{why:?}");
        }
    }
}
