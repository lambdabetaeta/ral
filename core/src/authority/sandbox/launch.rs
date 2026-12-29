//! Launch images ([`ProgramImage`]) and OS confinement for external or bundled programs.
//! `Command::prepare` in `shell::exec::command` routes here for a host projection or a guest jail.
//!
//! Env, cwd and resource limits are the caller's, layered on the returned
//! launch exactly as on the unsandboxed path so the two cannot drift.  A
//! launcher that starts before the confinement gets no variable, so the
//! program's ride in its warrant.  bwrap ignores the launcher's `current_dir`
//! and starts the child in its namespace root, so the logical cwd rides the
//! argv as `--chdir`.
//!
//! macOS and Linux share one trampoline: the payload is *ral*, as `ral
//! --warrant <w> <r>` (plus bwrap's stream slots). The warrant on slot `w`
//! names the confinement (a Seatbelt profile or an inherited Landlock
//! ruleset) and the image to run. Slot `r` carries the program's report.
//! On Linux the trampoline supervises inside bwrap or the guest jail. It
//! enters Landlock after bwrap's mounts, which Landlock would forbid.
//! Windows has no trampoline: the parent applies the `LowBox` token at spawn.

#[cfg(target_os = "linux")]
use super::linux::{
    Wrapper,
    landlock::{self, View},
};
#[cfg(unix)]
use super::warrant::{FdPlan, KernelPolicy, Slots, Warrant};
use super::{Denials, SandboxProjection};
use crate::Role;
use crate::authority::policy::{Admitted, Baseline, GrantStack, Program};
use crate::data::datum::Datum;
use crate::environ::ChildEnv;
use crate::error::Error;
use crate::fact::{LaunchFailure, PinFailure};
use crate::io::child::{Connection, PendingDrains};

#[cfg(unix)]
use crate::fact::{ParcelRole, ParcelStep};

#[cfg(target_os = "linux")]
use crate::path::CwdPath;
use crate::path::RealPath;
#[cfg(unix)]
use crate::process::TerminalSnapshot;
#[cfg(seccomp)]
use crate::process::jail::{Identity, Network};
#[cfg(target_os = "linux")]
use crate::process::launch::WrappedLaunch;
#[cfg(unix)]
use crate::process::report::Report;
use crate::process::{Group, Ownership, Placement, Spawned};
use std::borrow::Cow;
#[cfg(unix)]
use std::ffi::OsString;
use std::io;
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(any(target_os = "macos", seccomp))]
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;

pub(super) fn refused(cause: LaunchFailure) -> Error {
    Error::new(cause)
}

/// In a guest the jail takes the place of bwrap. The trampoline enters any
/// projection under it.
pub(crate) enum Confinement {
    Unconfined,
    Projected(Box<SandboxProjection>),
    #[cfg(seccomp)]
    Guest {
        jail: crate::process::jail::GuestJail,
        projection: Option<Box<SandboxProjection>>,
    },
}

pub(crate) enum ProgramLaunch {
    Direct(crate::process::Launch),
    /// A confined program's, in a session of its own.
    #[cfg(target_os = "linux")]
    Wrapped(WrappedLaunch),
    #[cfg(target_os = "macos")]
    Wrapped(crate::process::Launch),
    /// A Windows launch whose `AppContainer` token the spawn mints: `image` is
    /// what that token must load.
    #[cfg(windows)]
    Contained {
        launch: crate::process::Launch,
        projection: Box<SandboxProjection>,
        image: Option<RealPath>,
    },
}

/// A launch with its streams, the only one that can be spawned beside ral.
pub(crate) struct Connected {
    launch: ProgramLaunch,
    placement: Placement,
}

impl ProgramLaunch {
    /// For all but the streams: [`Self::connect`] replaces those.
    pub(crate) fn launch_mut(&mut self) -> &mut crate::process::Launch {
        match self {
            Self::Direct(launch) => launch,
            #[cfg(target_os = "linux")]
            Self::Wrapped(launch) => launch.launch_mut(),
            #[cfg(target_os = "macos")]
            Self::Wrapped(launch) => launch,
            #[cfg(windows)]
            Self::Contained { launch, .. } => launch,
        }
    }

    /// Give the program its streams. A confined one never gets the person's
    /// terminal, but a private one if `placement` lends and a stream is a terminal.
    #[cfg_attr(
        windows,
        expect(clippy::unnecessary_wraps, reason = "Unix may open a terminal")
    )]
    pub(crate) fn connect(
        mut self,
        io: Connection,
        placement: Placement,
    ) -> io::Result<(Connected, PendingDrains)> {
        #[cfg(unix)]
        let (io, placement) = if let Self::Wrapped(_) = &self {
            let mut loan = placement.loan();
            let io = io.enclose(&mut loan)?;
            let lent = loan.filter(TerminalSnapshot::is_private);
            (
                io,
                lent.map_or(Placement::NewSession, Placement::Foreground),
            )
        } else {
            (io, placement)
        };
        let drains = io.install(self.launch_mut());
        let connected = Connected {
            launch: self,
            placement,
        };
        Ok((connected, drains))
    }

    /// Spawn with null streams.
    #[cfg(unix)]
    pub(crate) fn spawn_detached(
        mut self,
        scope: &crate::process::Scope,
    ) -> Result<crate::process::group::Survivor, crate::process::Unstarted> {
        use crate::process::StdioSpec::Null;
        self.launch_mut().stdin(Null).stdout(Null).stderr(Null);
        match self {
            Self::Direct(launch) => launch.spawn_detached(scope),
            #[cfg(target_os = "linux")]
            Self::Wrapped(launch) => launch.spawn_detached(scope),
            #[cfg(target_os = "macos")]
            Self::Wrapped(launch) => launch.spawn_detached(scope),
        }
    }

    /// Spawn with the streams that the launch was built with.
    #[cfg(test)]
    pub(crate) fn spawn(
        self,
        placement: Placement,
        scope: &crate::process::Scope,
    ) -> Result<Spawned<Group>, crate::process::Unstarted> {
        Connected {
            launch: self,
            placement,
        }
        .spawn(scope)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn output(self) -> Result<std::process::Output, crate::process::Unstarted> {
        match self {
            Self::Direct(launch) => launch.output(),
            #[cfg(target_os = "linux")]
            Self::Wrapped(launch) => launch.output(),
            #[cfg(target_os = "macos")]
            Self::Wrapped(launch) => launch.output(),
        }
    }
}

impl Connected {
    pub(crate) fn spawn(
        self,
        scope: &crate::process::Scope,
    ) -> Result<Spawned<Group>, crate::process::Unstarted> {
        let Self { launch, placement } = self;
        match launch {
            ProgramLaunch::Direct(launch) => launch.spawn(placement, scope),
            #[cfg(unix)]
            ProgramLaunch::Wrapped(launch) => {
                #[cfg(target_os = "linux")]
                let mut spawned = launch.spawn(scope)?;
                #[cfg(target_os = "macos")]
                let mut spawned = launch.spawn(Placement::NewSession, scope)?;
                if let Some(loan) = placement.loan() {
                    spawned.terminal =
                        loan.lent(crate::process::Pgid::of_child(spawned.child.id()));
                }
                Ok(spawned)
            }
            #[cfg(windows)]
            ProgramLaunch::Contained {
                mut launch,
                projection,
                image,
            } => {
                scope.poll()?;
                let token = super::windows::session::confine(&projection, image.as_ref(), scope)?;
                launch.contain(Box::new(token));
                launch.spawn(placement, scope)
            }
        }
    }
}

impl Confinement {
    pub(crate) fn of(grants: &GrantStack, baseline: &Baseline, admitted: &Admitted) -> Self {
        let projection = SandboxProjection::of(grants, baseline, Some(admitted)).map(Box::new);
        #[cfg(seccomp)]
        if let Some(jail) = crate::process::jail::guest() {
            return Self::Guest { jail, projection };
        }
        projection.map_or(Self::Unconfined, Self::Projected)
    }

    pub(crate) fn is_confined(&self) -> bool {
        !matches!(self, Self::Unconfined)
    }

    /// Build the launch, to which the caller adds environment, limits and any
    /// guest jail, in any order. `env` is what a warrant tells the program.
    pub(crate) fn launch(
        &self,
        image: &ProgramImage,
        args: &[Cow<'_, str>],
        ownership: Ownership,
        env: &ChildEnv<'_>,
    ) -> Result<ProgramLaunch, Error> {
        match self {
            Self::Projected(projection) => {
                sandboxed_command(projection, image, args, ownership, env)
            }
            Self::Unconfined => image.launch(args).map(ProgramLaunch::Direct),
            #[cfg(seccomp)]
            Self::Guest {
                projection: None, ..
            } => image.launch(args).map(ProgramLaunch::Direct),
            #[cfg(seccomp)]
            Self::Guest {
                projection: Some(projection),
                ..
            } => guest_trampolined(projection, image, args, ownership, env.vars())
                .map(ProgramLaunch::Wrapped),
        }
    }

    #[cfg(seccomp)]
    pub(crate) fn apply_guest_jail(
        &self,
        launch: &mut crate::process::Launch,
        identity: Identity,
        ownership: Ownership,
        offline: bool,
        shown: &str,
        args: &[Cow<'_, str>],
    ) -> Result<(), Error> {
        if let Self::Guest { jail, .. } = self {
            // As typed, in ral's own quoting: what names the domain's remnants.
            let command = std::iter::once(shown)
                .chain(args.iter().map(AsRef::as_ref))
                .map(crate::syntax::quote::quote_word)
                .collect::<Vec<_>>()
                .join(" ");
            let network = if offline {
                Network::Isolated
            } else {
                Network::Shared
            };
            let deny =
                super::confinement_programs().map_err(|e| refused(LaunchFailure::Filter(e)))?;
            launch.apply_guest_jail(*jail, identity, ownership, network, deny, command)?;
        }
        Ok(())
    }

    /// The hint for a script whose `#!` `interpreter` this sandbox withholds.
    #[cfg_attr(
        not(unix),
        allow(unused_variables, reason = "Windows programs name no interpreter")
    )]
    pub(crate) fn interpreter_hint(&self, interpreter: &Path) -> Option<String> {
        match self {
            #[cfg(unix)]
            Self::Projected(projection) => super::interpreter_hint(projection, interpreter),
            #[cfg(seccomp)]
            Self::Guest {
                projection: Some(projection),
                ..
            } => super::interpreter_hint(projection, interpreter),
            _ => None,
        }
    }

    pub(crate) fn denials(
        &self,
        begun: impl FnOnce(&Spawned<Group>) -> Denials,
        spawned: &Spawned<Group>,
    ) -> Option<Denials> {
        self.is_confined().then(|| begun(spawned))
    }
}

/// A host file with its checked path and user spelling, or a bundled tool, run as ral itself.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub(crate) enum ProgramImage {
    File { real: RealPath, arg0: PathBuf },
    Tool(String),
}

impl From<Admitted> for ProgramImage {
    /// Consume the admission evidence, releasing its handles before launch.
    fn from(admitted: Admitted) -> Self {
        match admitted.into_program() {
            Program::File { arg0, located } => Self::File {
                real: located.into_real(),
                arg0,
            },
            Program::Tool(tool) => Self::Tool(tool.to_owned()),
        }
    }
}

impl ProgramImage {
    /// The `argv[0]` of the process that runs a bundled tool: uucore takes the
    /// name a tool calls itself from it.
    #[cfg(unix)]
    pub(super) fn tool(&self) -> Option<&str> {
        match self {
            Self::File { .. } => None,
            Self::Tool(tool) => Some(tool),
        }
    }

    /// A snapshot for tests that reuse one admitted program across launches.
    #[cfg(all(test, unix))]
    pub(crate) fn of(admitted: &Admitted) -> Self {
        match admitted.program() {
            Program::File { arg0, located } => Self::File {
                real: located.real().clone(),
                arg0: arg0.clone(),
            },
            Program::Tool(tool) => Self::Tool((*tool).to_owned()),
        }
    }

    /// The plain launch of this image with `args`: unconfined, or for
    /// Windows to confine at the spawn.
    pub(crate) fn launch(&self, args: &[Cow<'_, str>]) -> Result<crate::process::Launch, Error> {
        let mut launch = match self {
            Self::File { real, arg0 } => {
                let mut launch = crate::process::Launch::new(real.as_path());
                launch.arg0(arg0);
                launch
            }
            Self::Tool(tool) => {
                let mut launch = super::reexec::launch(Role::BundledTool).map_err(|e| {
                    let cause = Box::new(crate::io::failure(&e));
                    refused(LaunchFailure::Pin(PinFailure::CurrentExecutableRead(cause)))
                        .with_context(format!("bundled tool '{tool}'"))
                })?;
                launch.arg0(tool).arg(tool);
                launch
            }
        };
        launch.args(args.iter().map(AsRef::as_ref));
        Ok(launch)
    }
}

/// The `#!` interpreter of the admitted file, read through its judged
/// handle: the parent's alone, to word a failure to start it.
#[cfg_attr(
    windows,
    allow(unused_variables, reason = "no Windows file names an interpreter")
)]
pub(crate) fn interpreter_of(admitted: &Admitted) -> Option<PathBuf> {
    #[cfg(unix)]
    if let Program::File { located, .. } = admitted.program() {
        return located.interpreter();
    }
    None
}

/// Describe a [`Launch`](crate::process::Launch) running `image` and its
/// arguments under the sandbox for `projection`; the caller applies env, cwd
/// and limits after.  Building only describes: it waits on nothing a stop
/// must end, so it can only be refused.  Its one wait is Linux's bwrap host
/// probe, run once per process.  Windows' stamps and the wait for a
/// trampoline's first word are the spawn's, under the scope it runs in.
///
/// Linux passes the cwd of `env` and `ownership` to the envelope.
///
/// macOS and Linux both launch the `ral --warrant` trampoline — Linux's under
/// bwrap — while Windows spawns the program itself, confined by the token the
/// spawn stamps on it.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        unused_variables,
        reason = "ownership is the bwrap argv's alone, and Windows needs no warrant"
    )
)]
fn sandboxed_command(
    projection: &SandboxProjection,
    image: &ProgramImage,
    args: &[Cow<'_, str>],
    ownership: Ownership,
    env: &ChildEnv<'_>,
) -> Result<ProgramLaunch, Error> {
    #[cfg(target_os = "linux")]
    {
        linux_sandboxed_command(projection, image, args, ownership, env).map(ProgramLaunch::Wrapped)
    }
    #[cfg(target_os = "macos")]
    {
        macos_sandboxed_command(projection, image, args, env.vars()).map(ProgramLaunch::Wrapped)
    }
    #[cfg(windows)]
    {
        // The token loads the image at its real path, a bundled tool's being
        // ral.exe's own; a Windows child has no warrant to enter.
        let loaded = match image {
            ProgramImage::File { real, .. } => Some(real.clone()),
            ProgramImage::Tool(_) => super::reexec::own_binary().map(|own| own.real().clone()),
        };
        Ok(ProgramLaunch::Contained {
            launch: image.launch(args)?,
            projection: Box::new(projection.clone()),
            image: loaded,
        })
    }
}

/// Reserve the trampoline's warrant and report slots in `fds`.
#[cfg(unix)]
pub(super) fn issue(warrant: Warrant, fds: &mut FdPlan) -> Result<(Slots, Report), Error> {
    let parcel = warrant.parcel().map_err(refused)?;
    let warrant_at = fds
        .lend(parcel.as_fd(), ParcelRole::Warrant)
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let (reader, writer) = crate::process::cloexec_socketpair().map_err(|e| {
        refused(LaunchFailure::Parcel(super::warrant::parcel_io(
            ParcelRole::ReportSocket,
            ParcelStep::Create,
            &e,
        )))
    })?;
    let (kept, report_at) = fds
        .keep(writer.as_fd(), ParcelRole::ReportSocket)
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let slots = Slots {
        warrant: warrant_at,
        report: report_at,
        #[cfg(target_os = "linux")]
        streams: None,
    };
    Ok((slots, Report::new(reader, kept)))
}

/// Launch the trampoline under pinned bwrap. Kept launches require pidfd
/// signalling for the payload group.
#[cfg(target_os = "linux")]
fn linux_sandboxed_command(
    projection: &SandboxProjection,
    image: &ProgramImage,
    args: &[Cow<'_, str>],
    ownership: Ownership,
    env: &ChildEnv<'_>,
) -> Result<WrappedLaunch, Error> {
    if ownership == Ownership::Kept {
        crate::process::group::pidfd::group_signalling().map_err(kernel_floor)?;
    }
    let wrapper = Wrapper::of_process(&projection.fs).map_err(refused)?;
    let (cwd, env) = (Some(env.cwd()), env.vars());
    wrapped(&wrapper, projection, image, args, cwd, ownership, env)
}

/// The ruleset and bwrap command are built from the same mount plan.
#[cfg(target_os = "linux")]
pub(super) fn wrapped(
    wrapper: &Wrapper<'_>,
    projection: &SandboxProjection,
    image: &ProgramImage,
    args: &[Cow<'_, str>],
    chdir: Option<&CwdPath>,
    ownership: Ownership,
    env: Vec<(OsString, OsString)>,
) -> Result<WrappedLaunch, Error> {
    let fs = projection
        .fs
        .rendered()
        .map_err(|e| refused(LaunchFailure::Projection(e)))?;
    let shown =
        super::linux::MountPlan::of(&fs).map_err(|e| refused(LaunchFailure::Projection(e)))?;
    let mut fds = FdPlan::default();
    let confinement = landlock::build(
        &projection.exec,
        &projection.unsearched,
        &projection.fs,
        View::Wrapper {
            shown: &shown,
            writes: fs.lists().map(|lists| lists.write.as_slice()),
        },
        wrapper.host.landlock,
        &mut fds,
    )?;
    let warrant = Warrant::new(KernelPolicy(confinement), ownership, image, args, env);
    let (slots, report) = issue(warrant, &mut fds)?;
    let bwrap = super::linux::bwrap_command(
        wrapper,
        shown,
        fds,
        slots,
        image.tool(),
        projection,
        chdir,
        ownership,
    )?;
    Ok(bwrapped(bwrap, report, ownership))
}

/// Launch the trampoline under the guest jail, with inherited streams.
#[cfg(seccomp)]
pub(super) fn guest_trampolined(
    projection: &SandboxProjection,
    image: &ProgramImage,
    args: &[Cow<'_, str>],
    ownership: Ownership,
    env: Vec<(OsString, OsString)>,
) -> Result<WrappedLaunch, Error> {
    if ownership == Ownership::Kept {
        crate::process::group::pidfd::group_signalling().map_err(kernel_floor)?;
    }
    let exec = projection.exec.meet_read(&projection.fs);
    let mut fds = FdPlan::default();
    let confinement = landlock::build(
        &exec,
        &projection.unsearched,
        &projection.fs,
        View::Guest,
        landlock::Landlock::probe(),
        &mut fds,
    )?;
    let warrant = Warrant::new(KernelPolicy(confinement), ownership, image, args, env);
    let (slots, report) = issue(warrant, &mut fds)?;
    let own = super::reexec::own().map_err(|e| refused(LaunchFailure::Pin(e)))?;
    let mut cmd = own.command();
    if let Some(tool) = image.tool() {
        cmd.arg0(tool);
    }
    cmd.args(slots.argv());
    let mut evidence = crate::process::launch::setup::Evidence::new().map_err(|e| {
        crate::process::launch::prepare_io(crate::fact::PrepareStep::ReadinessMark, &e)
    })?;
    fds.install(&mut cmd, &mut evidence);
    Ok(WrappedLaunch::jailed(cmd, ownership, report).with_setup_evidence(evidence))
}

/// The refusal of a kept confined launch on a kernel whose pidfds cannot
/// signal a process group.
#[cfg(target_os = "linux")]
pub(super) fn kernel_floor(why: crate::fact::KernelFeatureFailure) -> Error {
    refused(LaunchFailure::Unavailable(
        crate::fact::UnavailableFailure::Kernel(why),
    ))
}

/// bwrap's command as a launch, with the trampoline's report.
#[cfg(target_os = "linux")]
pub(super) fn bwrapped(
    (cmd, streams, diagnostics, evidence): (
        Command,
        crate::process::launch::WrapperStdio,
        std::fs::File,
        crate::process::launch::setup::Evidence,
    ),
    report: Report,
    ownership: Ownership,
) -> WrappedLaunch {
    WrappedLaunch::new(
        cmd,
        streams,
        diagnostics,
        crate::fact::LauncherRole::Bwrap,
        ownership,
        report,
    )
    .with_setup_evidence(evidence)
}

/// macOS: re-exec the pinned ral, with the compiled profile in its warrant,
/// so the child enters Seatbelt and only then becomes the target.  The
/// re-exec is by name, so the pin is verified first: a build swapped in
/// since boot (a mid-session `cargo install`) would otherwise run under our
/// confinement.
#[cfg(target_os = "macos")]
fn macos_sandboxed_command(
    projection: &SandboxProjection,
    image: &ProgramImage,
    args: &[Cow<'_, str>],
    env: Vec<(OsString, OsString)>,
) -> Result<crate::process::Launch, Error> {
    let own = super::reexec::own().map_err(|e| refused(LaunchFailure::Pin(e)))?;
    own.verify().map_err(|e| refused(LaunchFailure::Pin(e)))?;
    let profile = super::macos::build_profile(projection).map_err(refused)?;
    let mut fds = FdPlan::default();
    let (slots, report) = issue(
        Warrant::new(KernelPolicy(profile), image, args, env),
        &mut fds,
    )?;
    let mut evidence = crate::process::launch::setup::Evidence::new().map_err(|e| {
        crate::process::launch::prepare_io(crate::fact::PrepareStep::ReadinessMark, &e)
    })?;
    let mut cmd = own.command();
    if let Some(tool) = image.tool() {
        cmd.arg0(tool);
    }
    cmd.args(slots.argv());
    fds.install(&mut cmd, &mut evidence);
    Ok(crate::process::Launch::trampolined(cmd, report).with_setup_evidence(evidence))
}

/// The pinned ral, summoned to its slots.
#[cfg(all(test, target_os = "macos"))]
pub(super) fn trampoline(
    own: &super::reexec::Pinned,
    fds: FdPlan,
    slots: Slots,
    report: Report,
) -> crate::process::Launch {
    let mut cmd = own.command();
    cmd.args(slots.argv());
    let mut evidence = crate::process::launch::setup::Evidence::new().expect("test setup evidence");
    fds.install(&mut cmd, &mut evidence);
    crate::process::Launch::trampolined(cmd, report).with_setup_evidence(evidence)
}

/// Admit a program without restrictions for tests that bypass dispatch.
#[cfg(all(test, unix))]
pub(super) fn admitted(program: crate::authority::policy::Program) -> Admitted {
    crate::authority::policy::GrantStack::root()
        .admit(&Baseline::default(), program)
        .expect("an unrestricted stack admits everything")
}

#[cfg(all(test, target_os = "macos"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::sandbox::warrant::FdSlot;
    use crate::test_helper::{copy_program, plant_program};

    fn sh() -> Program {
        Program::file("/bin/sh").expect("/bin/sh exists")
    }

    /// Build the launch image for `program` without restrictions.
    fn image(program: Program) -> ProgramImage {
        ProgramImage::of(&admitted(program))
    }

    use crate::authority::policy::{ExecAllow, ExecDeny, ExecRules, FsOp, Rule};
    use crate::authority::sandbox::ExecProjection;
    use crate::{
        authority::policy::{FsAllow, GrantPath},
        authority::sandbox::{FsLists, FsProjection},
        path::{Excluded, GrantSpelling, Trace},
    };

    fn prefix(path: &str) -> FsAllow {
        FsAllow::Prefix(GrantPath::<Trace>::walk(GrantSpelling::new(path)).expect("a prefix walks"))
    }

    fn excluding(path: &str) -> GrantPath<Excluded> {
        GrantPath::<Excluded>::walk(GrantSpelling::new(path)).expect("an exclusion walks")
    }

    fn restrictive() -> SandboxProjection {
        SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                read: vec![prefix("/tmp")],
                write: vec![prefix("/tmp")],
                deny: vec![(FsOp::Read, excluding("/etc"))],
                ..FsLists::default()
            }),
            ..SandboxProjection::default()
        }
    }

    fn argv(launch: &crate::process::Launch) -> Vec<String> {
        (launch.command().get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// Whatever the child is to run crosses in its warrant, so its argv names
    /// only the trampoline asking for one and the slots its warrant and
    /// report arrive at.
    #[test]
    fn a_macos_launch_is_the_warrant_trampoline_alone() {
        for program in [sh(), Program::Tool("ls")] {
            let launch = macos_sandboxed_command(
                &restrictive(),
                &image(program),
                &["-l".into()],
                crate::test_helper::environment(),
            )
            .expect("build macOS command");
            let args = argv(&launch);
            let [flag, warrant, report] = &args[..] else {
                panic!("not `--warrant <w> <r>`: {args:?}");
            };
            assert_eq!(flag, Role::Warrant.flag());
            for at in [warrant, report] {
                FdSlot::parse(at, crate::fact::HandoffField::Warrant).expect("a slot");
            }
        }
    }

    /// Restrict writes to `write_dir`; keep net and exec unrestricted.
    fn write_confined_to(write_dir: &str) -> SandboxProjection {
        SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                read: std::iter::once(prefix(write_dir))
                    .chain(baseline())
                    .collect(),
                write: vec![prefix(write_dir)],
                deny: Vec::new(),
                ..FsLists::default()
            }),
            ..SandboxProjection::default()
        }
    }

    /// The host's baseline, which a confined child needs to start at all.
    fn host_system_reads() -> Baseline {
        crate::test_helper::core_runtime().baseline().clone()
    }

    /// Created on the host, outside any sandbox, so a confined child can write
    /// *into* it; the pid keeps it unique without randomness.
    fn unique_workdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ral_launch_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create work dir");
        dir
    }

    /// `launch` run to its end, stdin empty and the rest captured, so a
    /// denied write's diagnostic stays out of the test runner's output.
    fn confined(
        mut launch: crate::process::Launch,
    ) -> Result<std::process::Output, crate::process::Unstarted> {
        launch.stdin(crate::process::StdioSpec::Null);
        launch.output()
    }

    /// Whether `launch` started and succeeded.
    fn run_confined(launch: crate::process::Launch) -> bool {
        confined(launch).is_ok_and(|out| out.status.success())
    }

    /// The successful in-prefix write confirms the child started.
    #[test]
    fn external_denied_write_outside_fs_grant() {
        let work = unique_workdir("ext");
        let work_s = work.to_string_lossy().into_owned();
        let proj = write_confined_to(&work_s);

        let allowed = work.join("allowed.txt");
        let allowed_s = allowed.to_string_lossy().into_owned();
        let ok = macos_sandboxed_command(
            &proj,
            &image(sh()),
            &["-c".into(), format!("echo x > {allowed_s}").into()],
            crate::test_helper::environment(),
        )
        .expect("build host command (inside)");
        assert!(run_confined(ok), "write into the write prefix must succeed");
        assert!(allowed.exists(), "in-prefix write should have landed");

        let denied = std::env::temp_dir().join(format!("ral_denied_ext_{}", std::process::id()));
        let _ = std::fs::remove_file(&denied);
        let denied_s = denied.to_string_lossy().into_owned();
        let bad = macos_sandboxed_command(
            &proj,
            &image(sh()),
            &["-c".into(), format!("echo x > {denied_s}").into()],
            crate::test_helper::environment(),
        )
        .expect("build host command (outside)");
        assert!(
            !run_confined(bad),
            "write outside the write prefix must fail"
        );
        assert!(
            !denied.exists(),
            "out-of-prefix write must not have landed at {denied_s}"
        );

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_file(&denied);
    }

    /// An executable that writes its name into the file it is given.
    fn plant(dir: &std::path::Path, who: &str) -> std::path::PathBuf {
        let path = dir.join(who);
        plant_program(&path, format!("#!/bin/sh\necho {who} > \"$1\"\n"));
        path
    }

    /// `build` was judged a link to `a`, and is a link to `b` by the time the
    /// confined child starts: the child runs `a`, the file the warrant judged.
    #[test]
    fn a_confined_launch_runs_the_file_judged_not_what_its_link_names_later() {
        let work = unique_workdir("retarget");
        let (a, b) = (plant(&work, "a"), plant(&work, "b"));
        let link = work.join("build");
        std::os::unix::fs::symlink(&a, &link).expect("link to a");
        let judged = Program::file(&link).expect("the link names a program");
        std::fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink(&b, &link).expect("retarget to b");

        let mark = work.join("who");
        let cmd = macos_sandboxed_command(
            &write_confined_to(&work.to_string_lossy()),
            &image(judged),
            &[mark.to_string_lossy()],
            crate::test_helper::environment(),
        )
        .expect("build host command");
        assert!(run_confined(cmd), "the judged file must run");
        assert_eq!(
            std::fs::read_to_string(&mark).expect("the program wrote its name"),
            "a\n"
        );

        let _ = std::fs::remove_dir_all(&work);
    }

    /// The program runs by its real path and is told the spelling it was
    /// named by: `sh` prints its `argv[0]` as `$0` when given no other name.
    #[test]
    fn a_confined_program_sees_the_spelling_it_was_named_by_as_argv0() {
        let work = unique_workdir("argv0");
        let link = work.join("build");
        std::os::unix::fs::symlink("/bin/sh", &link).expect("link to sh");
        let mark = work.join("argv0");
        let cmd = macos_sandboxed_command(
            &write_confined_to(&work.to_string_lossy()),
            &image(Program::file(&link).expect("the link names a program")),
            &[
                "-c".into(),
                format!("printf %s \"$0\" > {}", mark.display()).into(),
            ],
            crate::test_helper::environment(),
        )
        .expect("build host command");
        assert!(run_confined(cmd), "the program must run");
        assert_eq!(
            std::fs::read_to_string(&mark).expect("the program wrote its name"),
            link.to_string_lossy()
        );

        let _ = std::fs::remove_dir_all(&work);
    }

    /// The same proof for a bundled tool.
    #[cfg(feature = "coreutils")]
    #[test]
    fn bundled_tool_denied_outside_fs_grant() {
        let work = unique_workdir("bun");
        let work_s = work.to_string_lossy().into_owned();
        let proj = write_confined_to(&work_s);

        let allowed = work.join("sub");
        let allowed_s = allowed.to_string_lossy().into_owned();
        let ok = macos_sandboxed_command(
            &proj,
            &image(Program::Tool("mkdir")),
            &[allowed_s.into()],
            crate::test_helper::environment(),
        )
        .expect("build bundled command (inside)");
        assert!(run_confined(ok), "mkdir into the write prefix must succeed");
        assert!(allowed.is_dir(), "in-prefix mkdir should have landed");

        let denied = std::env::temp_dir().join(format!("ral_denied_bun_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&denied);
        let denied_s = denied.to_string_lossy();
        let bad = macos_sandboxed_command(
            &proj,
            &image(Program::Tool("mkdir")),
            std::slice::from_ref(&denied_s),
            crate::test_helper::environment(),
        )
        .expect("build bundled command (outside)");
        assert!(
            !run_confined(bad),
            "mkdir outside the write prefix must fail"
        );
        assert!(
            !denied.exists(),
            "out-of-prefix mkdir must not have landed at {denied_s}"
        );

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&denied);
    }

    /// A fresh work directory under its canonical name, which is what the
    /// kernel matches and what a frozen allowance holds.
    fn scratch(tag: &str) -> std::path::PathBuf {
        std::fs::canonicalize(unique_workdir(tag)).expect("canonical work dir")
    }

    /// Reads `read` and the baseline, as every restricted region does, and writes
    /// `write`, with `deny` carved out of both and `exec` as given.
    fn confined_to(
        read: &[&Path],
        write: &[&Path],
        deny: &[&str],
        exec: ExecProjection,
    ) -> SandboxProjection {
        let scopes = |dirs: &[&Path]| {
            dirs.iter()
                .map(|d| prefix(&d.to_string_lossy()))
                .collect::<Vec<_>>()
        };
        SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                read: scopes(read).into_iter().chain(baseline()).collect(),
                write: scopes(write),
                deny: deny.iter().map(|d| (FsOp::Read, excluding(d))).collect(),
                ..FsLists::default()
            }),
            exec,
            ..SandboxProjection::default()
        }
    }

    /// `every` program, and nothing else.
    fn every() -> ExecProjection {
        let every: ExecRules = std::iter::once(Rule::Allow(ExecAllow::Any)).collect();
        ExecProjection::Restricted(every.for_kernel())
    }

    /// A Mach-O of this user's own, ad-hoc signed so that relocating it is
    /// not what kills it.
    fn mach_o(dir: &Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        copy_program(Path::new("/usr/bin/true"), &path);
        let signed = std::process::Command::new("codesign")
            .args(["--force", "-s", "-"])
            .arg(&path)
            .status()
            .expect("run codesign");
        assert!(signed.success(), "ad-hoc signing {}", path.display());
        path
    }

    /// Law 7 (§7.4): Seatbelt starts no program the fs rules do not let it
    /// read, so one that runs only through `every` is no run place for a
    /// descendant unless the fs reads it.
    #[test]
    fn a_descendant_starts_no_program_every_admits_and_the_fs_does_not_read() {
        let (bin, mark) = (scratch("law7_bin"), scratch("law7_mark"));
        let (prog, ran) = (mach_o(&bin, "prog"), mark.join("ran"));
        let starts = |read: &[&Path]| {
            let _ = std::fs::remove_file(&ran);
            let line = format!("{} && echo > {}", prog.display(), ran.display());
            let cmd = macos_sandboxed_command(
                &confined_to(read, &[&mark], &[], every()),
                &image(sh()),
                &["-c".into(), line.into()],
                crate::test_helper::environment(),
            )
            .expect("build host command");
            run_confined(cmd);
            ran.exists()
        };
        assert!(starts(&[&mark, &bin]), "control: the fs reads the program");
        assert!(
            !starts(&[&mark]),
            "a Mach-O the fs does not read started under `every`"
        );
        let _ = std::fs::remove_dir_all(&bin);
        let _ = std::fs::remove_dir_all(&mark);
    }

    /// A `#!/bin/sh` script, launched with `/bin/sh` excluded by the exec
    /// table (`fs_deny` empty) or by the fs (`exec` unrestricted by it): how
    /// its start went, and the hint the shell would add.
    fn launch_with_excluded_shell(
        by_exec: bool,
    ) -> (
        Result<std::process::Output, crate::process::Unstarted>,
        Option<String>,
    ) {
        let work = scratch(if by_exec { "excl_exec" } else { "excl_fs" });
        let script = work.join("run");
        plant_program(&script, "#!/bin/sh\nexit 0\n");
        let projection = if by_exec {
            let shell =
                GrantPath::<Excluded>::walk(GrantSpelling::new("/bin/sh")).expect("/bin/sh walks");
            let exec: ExecRules = [
                Rule::Allow(ExecAllow::Any),
                Rule::Deny(Box::new(ExecDeny::File(shell))),
            ]
            .into_iter()
            .collect();
            confined_to(
                &[&work],
                &[&work],
                &[],
                ExecProjection::Restricted(exec.for_kernel()),
            )
        } else {
            confined_to(&[&work, Path::new("/bin")], &[&work], &["/bin/sh"], every())
        };
        let admitted = admitted(Program::file(script).expect("a script"));
        let interpreter = interpreter_of(&admitted).expect("a script names its interpreter");
        let launch = macos_sandboxed_command(
            &projection,
            &ProgramImage::of(&admitted),
            &[],
            crate::test_helper::environment(),
        )
        .expect("build host command");
        let out = confined(launch);
        let hint = super::super::interpreter_hint(&projection, &interpreter);
        let _ = std::fs::remove_dir_all(&work);
        (out, hint)
    }

    /// The kernel refusing a script's `execve`, as the trampoline reports it.
    fn refused(out: &Result<std::process::Output, crate::process::Unstarted>) -> bool {
        matches!(
            out,
            Err(crate::process::Unstarted::Program(e))
                if e.kind() == std::io::ErrorKind::PermissionDenied
        )
    }

    /// No allowance reopens an excluded interpreter, and the hint says which
    /// exclusion it is (§7.1).
    #[test]
    fn a_script_whose_interpreter_is_excluded_fails_and_the_hint_names_it() {
        for by_exec in [true, false] {
            let (out, hint) = launch_with_excluded_shell(by_exec);
            assert!(refused(&out), "by exec: {by_exec}; {out:?}");
            let hint = hint.unwrap_or_default();
            assert!(
                hint.contains("is excluded by") && hint.contains("/bin/sh"),
                "by exec: {by_exec}; {hint}"
            );
        }
    }

    /// A script whose interpreter lies outside the read set, exec
    /// unrestricted, is refused by Seatbelt, and the hint names the read that
    /// admits it.
    #[test]
    fn a_script_whose_interpreter_is_unread_fails_and_the_hint_names_the_read() {
        let (work, lib) = (scratch("unread_work"), scratch("unread_lib"));
        let interp = lib.join("sh");
        copy_program(Path::new("/bin/sh"), &interp);
        let script = work.join("run");
        plant_program(&script, format!("#!{}\nexit 0\n", interp.display()));
        let projection = confined_to(&[&work], &[&work], &[], ExecProjection::Unrestricted);
        let admitted = admitted(Program::file(script).expect("a script"));
        let interpreter = interpreter_of(&admitted).expect("a script names its interpreter");
        let launch = macos_sandboxed_command(
            &projection,
            &ProgramImage::of(&admitted),
            &[],
            crate::test_helper::environment(),
        )
        .expect("build host command");
        let out = confined(launch);
        let hint = super::super::interpreter_hint(&projection, &interpreter).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&lib);
        assert!(refused(&out), "{out:?}");
        assert!(
            hint.contains("lies outside what the grant allows to be read")
                && hint.contains("allow: [read: [`absolute ")
                && hint.contains(&interp.display().to_string()),
            "{hint}"
        );
    }

    #[test]
    fn a_refused_exec_hint_keeps_the_interpreter_read_before_spawn() {
        use crate::authority::grant::value::{Grant, Side, Target, listed};
        use crate::test_helper::{absolute, layer, stack};
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("run");
        plant_program(&script, "#!/bin/sh\n");
        let grants = stack([layer(Grant {
            allow: Side {
                read: listed([absolute(tmp.path())]),
                run: listed([Target::File(absolute(&script))]),
                ..Side::default()
            },
            ..Grant::default()
        })]);
        let baseline = host_system_reads();
        let admitted = grants
            .admit(&baseline, Program::file(&script).unwrap())
            .unwrap();
        let projection = SandboxProjection::of(&grants, &baseline, Some(&admitted)).unwrap();
        let interpreter = interpreter_of(&admitted).expect("a script names its interpreter");
        let launch = macos_sandboxed_command(
            &projection,
            &ProgramImage::of(&admitted),
            &[],
            crate::test_helper::environment(),
        )
        .unwrap();
        plant_program(&script, "#!/usr/bin/false\n");
        let out = confined(launch);
        assert!(refused(&out), "{out:?}");
        let hint = super::super::interpreter_hint(&projection, &interpreter).unwrap_or_default();
        assert!(hint.contains("its interpreter /bin/sh"), "{hint}");
        assert!(!hint.contains("/usr/bin/false"), "{hint}");
    }

    /// A system script whose system interpreter lies elsewhere: no grant of
    /// the script's directory admits the interpreter, only support does.
    fn system_script_elsewhere() -> Option<std::path::PathBuf> {
        use super::super::carriers::trusted_real;

        let scripts = std::fs::read_dir("/usr/bin").ok()?;
        scripts.flatten().map(|e| e.path()).find(|script| {
            let Some(program) = Program::file(script) else {
                return false;
            };
            let admitted = admitted(program);
            let Program::File { located, .. } = admitted.program() else {
                return false;
            };
            trusted_real(script).is_some()
                && located.interpreter().is_some_and(|interpreter| {
                    trusted_real(&interpreter).is_some() && interpreter.parent() != script.parent()
                })
        })
    }

    /// How the system script's start went under a restricted fs, beside
    /// `exec` as given: it starts, through the live support alone.
    fn start_system_script(
        script: &Path,
        run: Option<crate::authority::grant::value::Target>,
    ) -> Result<std::process::Output, crate::process::Unstarted> {
        use crate::authority::grant::value::{Grant, Side, listed};
        use crate::test_helper::{absolute, layer, stack};
        let work = scratch("support");
        let caps = Grant {
            allow: Side {
                read: listed([absolute(&work)]),
                run: run.and_then(|run| listed([run])),
                ..Side::default()
            },
            ..Grant::default()
        };
        let stack = stack([layer(caps)]);
        let baseline = host_system_reads();
        let program = Program::file(script).expect("a program");
        let admitted = stack
            .admit(&baseline, program)
            .expect("the grant admits the script");
        let projection = SandboxProjection::of(&stack, &baseline, Some(&admitted))
            .expect("a restricted fs sandboxes");
        let launch = macos_sandboxed_command(
            &projection,
            &ProgramImage::of(&admitted),
            &[],
            crate::test_helper::environment(),
        )
        .expect("build host command");
        let out = confined(launch);
        let _ = std::fs::remove_dir_all(&work);
        out
    }

    /// A trusted script starts through its interpreter's support, whether the
    /// grant supplies `exec` (admitting the script's directory alone) or
    /// omits it.
    #[test]
    fn a_trusted_script_starts_through_its_interpreters_support() {
        use crate::authority::grant::value::Target;
        let Some(script) = system_script_elsewhere() else {
            eprintln!("skipping: no system script under /usr/bin");
            return;
        };
        let dir = crate::test_helper::absolute(script.parent().expect("a directory"));
        for run in [Some(Target::Dir(dir)), None] {
            let out = start_system_script(&script, run.clone());
            assert!(
                out.is_ok(),
                "run {run:?}: the script did not start: {out:?}"
            );
        }
    }

    /// Excluding the Git shim's unused candidate leaves the shim runnable.
    #[test]
    fn an_excluded_shim_candidate_the_stub_does_not_use_refuses_nothing() {
        use crate::authority::grant::value::{Grant, Side, Target, listed};
        use crate::test_helper::{absolute, layer, stack};
        let stub = Path::new("/usr/bin/git");
        let used = std::process::Command::new("xcrun")
            .args(["--find", "git"])
            .output()
            .ok()
            .and_then(|o| std::fs::canonicalize(String::from_utf8(o.stdout).ok()?.trim()).ok());
        let unused = used.and_then(|used| {
            super::super::carriers::shims(crate::test_helper::trace(stub).real())
                .into_iter()
                .filter_map(|c| std::fs::canonicalize(c).ok())
                .find(|c| *c != used)
        });
        let Some(unused) = unused else {
            eprintln!("skipping: the stub has one candidate here");
            return;
        };
        let caps = Grant {
            allow: Side {
                run: listed([Target::Dir(absolute("/usr/bin"))]),
                ..Side::default()
            },
            deny: Side {
                run: listed([Target::File(absolute(&unused))]),
                ..Side::default()
            },
        };
        let stack = stack([layer(caps)]);
        let baseline = host_system_reads();
        let admitted = stack
            .admit(&baseline, Program::file(stub).expect("git stub"))
            .expect("the grant admits the stub");
        let projection =
            SandboxProjection::of(&stack, &baseline, Some(&admitted)).expect("exec is restricted");
        let launch = macos_sandboxed_command(
            &projection,
            &ProgramImage::of(&admitted),
            &["--version".into()],
            crate::test_helper::environment(),
        )
        .expect("build host command");
        let out = confined(launch).expect("the stub starts");
        assert!(out.status.success(), "{out:?}");
    }

    /// The baseline, as read scopes.
    fn baseline() -> Vec<FsAllow> {
        host_system_reads().allows().cloned().collect()
    }

    /// `cat file` confined to reading `read` and the baseline, minus `deny`.
    fn reads(read: Vec<FsAllow>, deny: Vec<GrantPath<Excluded>>, file: &Path) -> bool {
        let projection = SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                read: read.into_iter().chain(baseline()).collect(),
                write: Vec::new(),
                deny: deny.into_iter().map(|d| (FsOp::Read, d)).collect(),
                ..FsLists::default()
            }),
            ..SandboxProjection::default()
        };
        let cat = Program::file("/bin/cat").expect("/bin/cat exists");
        let args = [file.to_string_lossy()];
        run_confined(
            macos_sandboxed_command(
                &projection,
                &image(cat),
                &args,
                crate::test_helper::environment(),
            )
            .expect("build command"),
        )
    }

    /// Two directories holding a file `f`, and a link `link` to the first.
    fn linked_dirs(
        tag: &str,
    ) -> (
        std::path::PathBuf,
        [std::path::PathBuf; 2],
        std::path::PathBuf,
    ) {
        let root = scratch(tag);
        let dirs = ["a", "b"].map(|d| {
            let dir = root.join(d);
            std::fs::create_dir(&dir).expect("dir");
            std::fs::write(dir.join("f"), d).expect("file");
            dir
        });
        let link = root.join("link");
        std::os::unix::fs::symlink(&dirs[0], &link).expect("link");
        (root, dirs, link)
    }

    /// An allowance renders as the real path it froze (§7.3): a spelling that
    /// becomes a real directory, or a link retargeted, reaches nothing new.
    #[test]
    fn an_allowance_through_a_respelled_link_reaches_nothing_beneath_the_new_name() {
        let (root, [a, b], link) = linked_dirs("respell");
        let held = prefix(&link.to_string_lossy());
        let frozen = || vec![held.clone()];
        assert!(reads(frozen(), Vec::new(), &link.join("f")), "control");

        std::fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink(&b, &link).expect("retarget");
        assert!(
            !reads(frozen(), Vec::new(), &link.join("f")),
            "the redirect reached b"
        );
        assert!(
            reads(frozen(), Vec::new(), &a.join("f")),
            "the frozen target stays"
        );

        std::fs::remove_file(&link).expect("unlink");
        std::fs::create_dir(&link).expect("a real directory");
        std::fs::write(link.join("f"), "new").expect("file");
        assert!(
            !reads(frozen(), Vec::new(), &link.join("f")),
            "the new directory was reached"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An exclusion follows its name to wherever the name leads when the
    /// grant is made.
    #[test]
    fn an_exclusion_follows_a_retargeted_spelling() {
        let (root, [a, b], link) = linked_dirs("exclusion");
        std::fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink(&b, &link).expect("retarget");
        let whole = || vec![prefix(&root.to_string_lossy())];
        let deny = || vec![excluding(&link.to_string_lossy())];
        assert!(reads(whole(), Vec::new(), &b.join("f")), "control");
        assert!(
            !reads(whole(), deny(), &b.join("f")),
            "the new spelling's target stayed readable"
        );
        assert!(
            reads(whole(), deny(), &a.join("f")),
            "the old target is no longer excluded"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
