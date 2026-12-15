//! The owned process-launch value, built once and handed over once.
//!
//! Preparation owns the choices and resources; `ChildSetup::install` fixes
//! their child-side order; spawning releases child-only descriptors before
//! hearing the payload. No configuration method registers a launch-owned hook.
//!
//! Unix lowers it back to `std::process::Command`; Windows drives
//! `CreateProcessW` itself, because handle admission and Job Object
//! membership must be creation-time facts.

use crate::environ::ChildEnv;
use crate::error::Error;
use crate::fact::{
    LaunchFailure, PrepareCause, PrepareFailure, PrepareStep, PrepareSubject, Reason,
};
#[cfg(unix)]
use crate::fact::{LauncherFailure, LauncherRole, OsFailure};
use crate::process::{GroupHandle, LeaderGroup};
#[cfg(unix)]
pub(crate) mod setup;
#[cfg(unix)]
use crate::process::site::Surface;
#[cfg(unix)]
use crate::site::site;
use std::ffi::OsStr;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_args;
#[cfg(windows)]
pub(crate) use windows::{ContainerToken, Launch, RawChild};

#[cfg(unix)]
pub(crate) struct Launch {
    cmd: std::process::Command,
    pub(super) setup: ChildSetup,
    /// Owned until a spawn hands it on.
    domain: Option<crate::process::domain::Domain>,
    launcher: Option<Launcher>,
    evidence: Option<setup::Evidence>,
}

/// What a confined launch execs in the program's place: blamed by `role`
/// when it cannot start, and believed through its trampoline's report.
#[cfg(unix)]
struct Launcher {
    role: LauncherRole,
    report: crate::process::report::Report,
    /// An envelope's own stderr, which is not the payload's.
    #[cfg(target_os = "linux")]
    diagnostics: Option<std::fs::File>,
    /// A kept envelope's: its trampoline hands its payload's group over
    /// before it starts the program.
    #[cfg(target_os = "linux")]
    hands_over: bool,
}

#[cfg(unix)]
impl Launcher {
    /// The first word, once the fork has left the child the writer's only
    /// copies. A group handed over lands in `payload` before the trampoline
    /// is told to go on, so every later failure kills it. `piped` reads the
    /// stderr a launcher shares with its program.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            reason = "only a Linux envelope hands a group over"
        )
    )]
    fn heard(
        self,
        scope: &crate::process::Scope,
        payload: &mut Option<GroupHandle>,
        mut piped: impl FnMut() -> Option<String>,
    ) -> Result<crate::process::report::Testimony, Unstarted> {
        let Self {
            role,
            report,
            #[cfg(target_os = "linux")]
            diagnostics,
            #[cfg(target_os = "linux")]
            hands_over,
        } = self;
        let mut gone = || {
            #[cfg(target_os = "linux")]
            if let Some(file) = &diagnostics {
                return vanished(role, envelope::file_said(file));
            }
            vanished(role, piped())
        };
        let mut testimony = report.forked();
        #[cfg(target_os = "linux")]
        if hands_over {
            *payload = Some(GroupHandle::payload(testimony.group(scope, &mut gone)?));
            testimony.acknowledge(scope)?;
        }
        testimony.first(scope, &mut gone)?;
        Ok(testimony)
    }
}

/// The child's steps between fork and exec, prepared in the parent. The
/// order they are configured in is irrelevant: [`ChildSetup::install`] fixes
/// it once.
#[cfg(unix)]
#[derive(Default)]
pub(super) struct ChildSetup {
    stderr_to_stdout: bool,
    #[cfg(target_os = "linux")]
    streams: Option<EnvelopeStreams>,
    pub(super) session_limits: crate::process::ChildLimits,
    pub(super) grant_limits: Option<crate::process::limits::GrantLimits>,
    #[cfg(seccomp)]
    guest_jail: Option<crate::process::jail::linux::Entry>,
}

#[cfg(unix)]
impl ChildSetup {
    /// Register the child's one hook, in its one order. The incoming
    /// command's descriptor handoff runs first; the spawn appends placement,
    /// signal reset and the final exec-readiness mark. The hook owns every
    /// descriptor it uses, so they live until the command is dropped.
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
        let merge = evidence.check(setup::Context::Prepare(
            PrepareStep::MergeStderr,
            PrepareSubject::Stream(crate::fact::StandardStream::Stderr),
        ));
        #[cfg(target_os = "linux")]
        let capture = evidence.check(setup::Context::Prepare(
            PrepareStep::CapturePayloadStreams,
            PrepareSubject::Child,
        ));
        let session = crate::process::ChildLimits::checks(evidence);
        let grant = crate::process::limits::GrantLimits::checks(evidence);
        #[cfg(seccomp)]
        let jail_checks = guest_jail.as_ref().map(|jail| jail.checks(evidence));
        // SAFETY: all resources were prepared in the parent. The hook runs
        // only in the forked child, before exec, as `capture` requires; it
        // makes only async-signal-safe syscalls and neither allocates nor
        // locks. `std` has installed stdio. Merge before capture, capture before a
        // low RLIMIT_NOFILE, mandatory restrictions after session limits.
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
                    jail.enter_checked(checks)?;
                }
                Ok(())
            });
        }
    }
}

#[cfg(target_os = "linux")]
mod envelope;
#[cfg(target_os = "linux")]
use envelope::EnvelopeStreams;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use envelope::StandIn;
#[cfg(target_os = "linux")]
pub(crate) use envelope::{EnvelopeStdio, EnvelopedLaunch};

mod landing;

/// Lifetime intent: whether the session keeps owning, and so tears down, what
/// it launches. `Surrendered` is `detach`'s child, meant to outlive the
/// session. The Linux envelope ties only a kept payload's death to the session
/// and hands only its group over; the guest jail places a survivor outside its
/// engine's cgroup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub(crate) terminal: crate::process::TerminalHold,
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
    /// Apply `env`: its cwd, then its sets, then its unsets. The one way to
    /// give a launch a directory or environment, so none bypasses
    /// [`EnvVars::for_child`](crate::environ::EnvVars::for_child).
    pub(crate) fn situate(&mut self, env: ChildEnv<'_>) -> Result<&mut Self, Error> {
        let ChildEnv { cwd, set, unset } = env;
        self.current_dir(cwd);
        for (key, value) in set {
            let name = || crate::text::quote_native(key);
            nul_free(
                key,
                PrepareStep::Environment,
                PrepareSubject::EnvironmentKey(name()),
            )?;
            nul_free(
                value,
                PrepareStep::Environment,
                PrepareSubject::EnvironmentValue(name()),
            )?;
            self.env(key, value);
        }
        for key in unset {
            self.env_remove(key);
        }
        Ok(self)
    }
}

#[cfg(unix)]
impl Launch {
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        let cmd = site!(Surface::ProcessLaunch, std::process::Command::new(program));
        Self::from_command(cmd)
    }

    /// Adopt an existing `Command`. Set stdio and redirections on the
    /// returned `Launch`, never on the incoming one: `std` exposes no stdio
    /// getters, so the Windows arm cannot carry them across. Existing hooks
    /// (the descriptor handoff) precede [`ChildSetup::install`]; configure
    /// limits and redirections through `Launch`, not through incoming hooks.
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

    fn current_dir(&mut self, dir: impl Into<PathBuf>) -> &mut Self {
        self.cmd.current_dir(dir.into());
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
        ownership: Ownership,
        network: crate::process::jail::Network,
        deny: &'static crate::process::seccomp::Programs,
        command: String,
    ) -> Result<(), Error> {
        let (domain, entry) =
            crate::process::jail::linux::Entry::prepare(jail, ownership, network, deny, command)?;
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
    ) -> Created<impl FnOnce(&mut Unlanded<'_>) -> Result<(), Unstarted>> {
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
                .map_err(|e| prepare_io(PrepareStep::ReadinessMark, PrepareSubject::Child, &e))?;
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
        let hear = move |unlanded: &mut Unlanded<'_>| {
            let Some(launcher) = launcher else {
                return Ok(());
            };
            let testimony = launcher.heard(scope, &mut unlanded.payload, || {
                unlanded.child.stderr_said()
            })?;
            // Kept for the reaper, which amends the child's end by it.
            #[cfg(target_os = "linux")]
            unlanded.child.testify(testimony);
            #[cfg(not(target_os = "linux"))]
            drop(testimony);
            Ok(())
        };
        Ok((crate::process::ChildHandle::from_std(child), domain, hear))
    }

    /// Spawn *detached* by double fork: the survivor is this process's
    /// grandchild, reparented onto init in a session of its own, and at most its
    /// pid comes back.  Nothing here can then name it — the whole difference
    /// from [`Self::spawn`].
    ///
    /// So point all three standard streams at something that outlives this
    /// process; an inherited one dies with us, taking the survivor's writes
    /// with it. Under a guest jail the survivor joins the one `detached`
    /// cgroup every survivor shares, and its limits. Membership grants this
    /// launch no teardown authority, even on failure.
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
            .map_err(|e| prepare_io(PrepareStep::DetachedHandshake, PrepareSubject::Child, &e))?;
        setup.install(&mut cmd, &mut evidence);
        let survivor = fork(
            cmd,
            launcher.as_ref(),
            evidence,
            crate::process::group::spawn_detached_with_evidence,
        )?;
        if let Some(launcher) = launcher {
            launcher.heard(scope, &mut None, || None)?;
        }
        Ok(survivor)
    }

    /// The command, for a test that reads its argv.
    #[cfg(test)]
    pub(crate) fn command(&self) -> &std::process::Command {
        &self.cmd
    }

    /// Run to the end, for a test: the streams, and the ending as the
    /// reaper hands it to every waiter.
    #[cfg(test)]
    pub(crate) fn output(mut self) -> Result<std::process::Output, Unstarted> {
        self.stdout(StdioSpec::Piped).stderr(StdioSpec::Piped);
        let unstopped = crate::process::DurableRoot::default().child();
        Ok(output(
            self.spawn(crate::process::Placement::Inherit, &unstopped)?,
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

/// Fork, then release the parent's child-only descriptors before anything
/// is heard. A failed `execve` is the program's own, unless `launcher` was
/// to run in its place: then it is the launcher's, and a refusal. Ral's own
/// callers refuse NULs earlier ([`nul_free`]); `Prepare` is the backstop for
/// the rest.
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
    let mut evidence = evidence;
    let forked = spawn(&mut cmd, &mut evidence);
    let subject = crate::fact::LaunchImageSubject::File(crate::path::shown(cmd.get_program()));
    drop(cmd);
    forked.map_err(|error| match (error, launcher) {
        (Prepare(error), _) => {
            Unstarted::Refused(refused(evidence.reported_failure().unwrap_or_else(|| {
                LaunchFailure::Launcher(match error.raw_os_error() {
                    Some(_) => LauncherFailure::SpawnBeforeSetup(
                        crate::fact::LauncherFailureSpawnBeforeSetup {
                            subject,
                            cause: OsFailure::from(&error),
                        },
                    ),
                    None => LauncherFailure::NonNativeExecError(
                        crate::fact::LauncherFailureNonNativeExecError {
                            subject,
                            cause: Box::new(crate::io::failure(&error)),
                        },
                    ),
                })
            })))
        }
        (Setup(failure), _) => Unstarted::Refused(refused(failure)),
        (Exec(error), None) => Unstarted::Program(error),
        (Exec(error), Some(launcher)) => Unstarted::Refused(refused(LaunchFailure::Launcher(
            LauncherFailure::Exec(crate::fact::LauncherFailureExec {
                launcher: launcher.role,
                cause: OsFailure::from(&error),
            }),
        ))),
    })
}

#[cfg(unix)]
fn vanished(launcher: LauncherRole, stderr: Option<String>) -> Error {
    refused(LaunchFailure::Launcher(LauncherFailure::DiedBeforeReport(
        crate::fact::LauncherFailureDiedBeforeReport { launcher, stderr },
    )))
}

/// Refuse `text` if it holds a NUL: no process byte string can.
pub(crate) fn nul_free(
    text: &OsStr,
    step: PrepareStep,
    subject: PrepareSubject,
) -> Result<(), Error> {
    if text.as_encoded_bytes().contains(&0) {
        Err(refused(LaunchFailure::Prepare(PrepareFailure {
            step,
            subject,
            cause: PrepareCause::Invalid(crate::fact::PrepareInvalid::Nul),
        })))
    } else {
        Ok(())
    }
}

pub(crate) fn refused(failure: LaunchFailure) -> Error {
    Error::new(Reason::Launch(Box::new(failure)))
}

pub(crate) fn prepare_io(
    step: PrepareStep,
    subject: PrepareSubject,
    error: &std::io::Error,
) -> Error {
    refused(LaunchFailure::Prepare(PrepareFailure {
        step,
        subject,
        cause: PrepareCause::Io(Box::new(crate::io::failure(error))),
    }))
}

/// A refused terminal handover to `leader`'s fresh group, a lone tenant's
/// or a pipeline anchor's.
pub(crate) fn handover_refused(leader: LeaderGroup<'_>, error: &std::io::Error) -> Error {
    prepare_io(
        PrepareStep::TerminalHandover,
        PrepareSubject::Group(u64::from(leader.label().as_raw().unsigned_abs()).into()),
        error,
    )
}

/// A child created and not yet landed. Unless it lands, its drop kills every
/// group it holds for the child, then the child, and reaps it: no exit from a
/// birth leaves either alive. The child, unreaped until then, pins the group
/// it leads.
struct Unlanded<'a> {
    child: &'a mut crate::process::ChildHandle,
    /// Whether the child leads a fresh group.
    led: bool,
    /// A kept envelope's payload group, once handed over.
    payload: Option<GroupHandle>,
}

impl Unlanded<'_> {
    /// Landed: the child and its groups are their collector's from here.
    /// Only this clone of the payload's handle goes; `land` took another.
    fn landed(self) {
        let mut landed = std::mem::ManuallyDrop::new(self);
        landed.payload = None;
    }
}

impl Drop for Unlanded<'_> {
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
    /// One birth for every landing: create the child under `step`, hear its
    /// launcher, a kept envelope's payload group first, then `land` on the
    /// group the child leads and on a clone of the payload's.
    ///
    /// A failed birth tears its child down, and only then drops `request`,
    /// restoring what it saved, and after it abandons the domain.
    fn born<R, G>(
        self,
        step: &crate::process::group::Step,
        request: R,
        scope: &crate::process::Scope,
        land: impl FnOnce(
            R,
            LeaderGroup<'_>,
            Option<GroupHandle>,
        ) -> Result<(G, crate::process::TerminalHold), (R, Unstarted)>,
    ) -> Result<Spawned<G>, Unstarted> {
        let (mut child, domain, hear) = self.create(step, scope)?;
        let mut unlanded = Unlanded {
            child: &mut child,
            led: step.leads(),
            payload: None,
        };
        let landed = match hear(&mut unlanded) {
            Ok(()) => land(
                request,
                unlanded.child.leader_group(),
                unlanded.payload.clone(),
            ),
            Err(why) => Err((request, why)),
        };
        match landed {
            Ok((group, terminal)) => {
                unlanded.landed();
                Ok(Spawned {
                    child,
                    group,
                    terminal,
                    domain,
                })
            }
            Err((request, why)) => {
                drop(unlanded);
                drop(request);
                if let Some(domain) = domain {
                    domain.abandon();
                }
                Err(why)
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[path = "launch/terminal_tests.rs"]
mod terminal_tests;

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod regression_tests;

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod identity_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::{Launch, Unstarted};
    use crate::environ::ChildEnv;
    use crate::fact::FailureCode as _;
    use crate::fact::{
        LaunchFailure, PrepareCause, PrepareFailure, PrepareStep, PrepareSubject, Reason,
    };
    use crate::process::{CancelCause, DurableRoot, Membership, Pgid, Placement, Scope, ScopeNode};

    fn unstopped() -> ScopeNode {
        DurableRoot::default().child()
    }

    /// `situate` refuses the pair with a NUL fact about `subject`.
    fn situate_refuses(key: &str, value: &str, subject: &PrepareSubject) {
        let cwd = crate::test_helper::process_cwd();
        let error = Launch::new("/bin/true")
            .situate(ChildEnv {
                cwd: cwd.as_path(),
                set: vec![(key.as_ref(), value.as_ref())],
                unset: Vec::new(),
            })
            .map(drop)
            .unwrap_err();
        let Reason::Launch(failure) = &error.reason else {
            panic!("a NUL is a launch refusal");
        };
        assert!(matches!(&**failure, LaunchFailure::Prepare(PrepareFailure {
            step: PrepareStep::Environment, subject: found, cause: PrepareCause::Invalid(crate::fact::PrepareInvalid::Nul),
        }) if found == subject));
        assert_eq!(error.failure_code().get(), 1);
    }

    #[test]
    fn situate_refuses_a_nul_value() {
        situate_refuses(
            "K",
            "a\0b",
            &PrepareSubject::EnvironmentValue(crate::text::quote_native(std::ffi::OsStr::new("K"))),
        );
    }

    #[test]
    fn situate_refuses_a_nul_key() {
        let subject =
            PrepareSubject::EnvironmentKey(crate::text::quote_native(std::ffi::OsStr::new("K\0")));
        situate_refuses("K\0", "v", &subject);
    }

    #[test]
    fn a_failed_session_limit_reports_its_exact_subject() {
        let mut launch = Launch::new("/bin/true");
        launch.limit_session(crate::process::ChildLimits {
            open_files: Some(u64::MAX - 1),
            ..Default::default()
        });
        let Err(Unstarted::Refused(error)) = launch.spawn(Placement::Inherit, &unstopped()) else {
            panic!("a soft limit above the hard limit must fail");
        };
        assert!(matches!(&error.reason, crate::fact::Reason::Launch(failure)
        if matches!(**failure, crate::fact::LaunchFailure::Prepare(crate::fact::PrepareFailure {
            step: crate::fact::PrepareStep::SessionLimit,
            subject: crate::fact::PrepareSubject::SessionLimit(crate::fact::SessionLimit::OpenFiles), ..
        }))));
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

    /// ral's own step failing refuses the launch; the `execve` failing is
    /// the program's.
    #[test]
    fn ral_s_failed_step_is_refused_and_the_program_s_exec_is_its_own() {
        let Err(Unstarted::Refused(why)) = Launch::new("/bin/sh").spawn(nobody(), &unstopped())
        else {
            panic!("a group nobody leads cannot be joined");
        };
        assert!(matches!(&why.reason, crate::fact::Reason::Launch(failure)
        if matches!(**failure, crate::fact::LaunchFailure::Prepare(crate::fact::PrepareFailure {
            step: crate::fact::PrepareStep::Group, ..
        }))));
        assert!(
            why.describe().contains("place the child in process group"),
            "{why}"
        );

        let missing =
            Launch::new("ral-no-such-program-exists").spawn(Placement::Inherit, &unstopped());
        assert!(
            matches!(&missing, Err(Unstarted::Program(e)) if e.kind() == std::io::ErrorKind::NotFound),
            "{:?}",
            missing.err()
        );
    }

    /// `program` run under a trampoline that is never told anything.
    fn confined(program: &str) -> Launch {
        let (reader, writer) = crate::process::cloexec_socketpair().expect("socketpair");
        Launch::trampolined(
            Launch::new(program).cmd,
            crate::process::report::Report::new(reader, writer.into()),
        )
    }

    /// Confinement changes whose the `execve` is, never whose ral's own
    /// step is: a failed placement is ral's, not the launcher's.
    #[test]
    fn a_confined_launch_s_failed_step_is_ral_s_and_its_exec_the_launcher_s() {
        let Err(Unstarted::Refused(why)) = confined("/bin/sh").spawn(nobody(), &unstopped()) else {
            panic!("a group nobody leads cannot be joined, confined or not");
        };
        assert!(matches!(&why.reason, crate::fact::Reason::Launch(failure)
        if matches!(**failure, crate::fact::LaunchFailure::Prepare(crate::fact::PrepareFailure {
            step: crate::fact::PrepareStep::Group, ..
        }))));
        assert!(
            why.describe().contains("place the child in process group"),
            "{why}"
        );

        let missing =
            confined("ral-no-such-program-exists").spawn(Placement::Inherit, &unstopped());
        let Err(Unstarted::Refused(why)) = missing else {
            panic!(
                "a launcher that cannot start is unavailable: {:?}",
                missing.err()
            );
        };
        assert!(matches!(&why.reason, crate::fact::Reason::Launch(failure)
            if matches!(**failure, crate::fact::LaunchFailure::Launcher(crate::fact::LauncherFailure::Exec(_)))));
    }

    /// A stand-in envelope isolates placement from backend support; actual
    /// envelope mode restoration is a separate PTY regression.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_envelope_leads_its_own_group_even_when_asked_to_inherit_or_join() {
        for placement in [Placement::Inherit, nobody()] {
            let dir = tempfile::tempdir().expect("the stand-in's directory");
            let launch = super::EnvelopedLaunch::stand_in(
                super::StandIn::Starts,
                std::process::Stdio::null(),
                dir.path(),
            );
            let mut spawned = launch.spawn(placement, &unstopped()).unwrap();
            let pid = Pgid::of_child(spawned.child.id()).as_pid();
            // The envelope is unreaped, so its pid is still its own.
            let led = rustix::process::getpgid(Some(pid));
            let status = spawned.child.reap().expect("reap envelope");
            assert!(status.success(), "{status:?}");
            assert_eq!(led, Ok(pid), "the envelope leads its own group");
            assert!(matches!(spawned.group, crate::process::Group::Enveloped(_)));
        }
    }

    /// A stop in force when a launch starts is the run's stop, and no child
    /// is made, confined or not.
    #[test]
    fn a_launch_started_under_a_stop_makes_no_child() {
        let stopped = unstopped();
        stopped.cancel(CancelCause::Cancelled);
        for launch in [Launch::new("/bin/sh"), confined("/bin/sh")] {
            let spawned = launch.spawn(Placement::Inherit, &stopped);
            assert!(
                matches!(spawned, Err(Unstarted::Stopped(_))),
                "{:?}",
                spawned.err()
            );
        }
        let survivor = confined("/bin/sh").spawn_detached(&stopped);
        assert!(
            matches!(survivor, Err(Unstarted::Stopped(_))),
            "{:?}",
            survivor.err()
        );
    }
}
