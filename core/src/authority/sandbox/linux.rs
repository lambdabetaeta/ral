//! Linux confinement uses bubblewrap. With `--new-session`, the group leader
//! is the PID namespace init or, without that namespace, the trampoline.
//! Kept launches signal that group by pidfd, excluding the monitor.
//!
//! IPC and UTS namespaces are private. PID and cgroup isolation depend on
//! [`SandboxFeatures`]; [`seccomp`] applies on x86-64 and aarch64. The network
//! veto unshares the network namespace; it does not filter endpoints.
//!
//! Policy binds use no-follow handles ([`Binds`]); GPU and standard device
//! mounts use names. Bind exclusion ancestors onto themselves to prevent
//! renames ([`Layer::Spine`]). After bwrap mounts, the trampoline enters
//! [`landlock`] before starting the program and reports its exact termination.
//! Filesystem rights in Landlock would forbid bwrap's setup mounts.

mod gpu;
mod host;
pub(crate) mod landlock;
mod mount_plan;
pub(crate) mod seccomp;

use gpu::GpuNodes;
pub(crate) use host::SandboxFeatures;
use mount_plan::Layer;
pub(crate) use mount_plan::{Binds, MountPlan};

use super::launch::refused;
use super::reexec::Pinned;
use super::warrant::{FdPlan, FdSlot, Slots, parcel};
use super::{FsProjection, SandboxProjection};
use crate::authority::policy::FsAllow;
use crate::error::Error;
use crate::fact::{
    FilterFailure, LaunchFailure, ParcelRole, PinnedBinary, ProjectionFailure, UnavailableFailure,
    WarrantFailure,
};
use crate::path::{Candidate, CwdPath, LexicalPath, RealPath, SearchPath};
use crate::process::Ownership;
use std::ffi::{OsStr, OsString};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;
use std::sync::OnceLock;

pub(super) const BWRAP: &str = "bwrap";

/// A pinned bwrap, and what probing it found.
type Bwrap = (Pinned, OnceLock<SandboxFeatures>);

/// Every bwrap on `PATH`, those the working folder chose last.
static BWRAPS: OnceLock<Vec<Bwrap>> = OnceLock::new();

/// Pin them at boot, using only absolute entries in the host's `PATH`.
pub(super) fn pin_bwrap() {
    BWRAPS.get_or_init(|| {
        let path = SearchPath::of(crate::host::var_os("PATH").unwrap_or_default(), None);
        let found = path.candidates(BWRAP).filter_map(Candidate::program);
        let mut pins: Vec<Bwrap> = found
            .filter_map(|(file, _)| Pinned::open(file.as_path().to_path_buf()))
            .map(|pin| (pin, OnceLock::new()))
            .collect();
        let folder = crate::host::cwd()
            .and_then(|cwd| RealPath::of(&LexicalPath::absolute(cwd.as_path())?).ok());
        // Stable: `PATH` order holds within each half.
        pins.sort_by_key(|(pin, _)| folder.as_ref().is_some_and(|at| chosen_in(at, pin)));
        pins
    });
}

/// Every pinned bwrap: some later grant may run any, so all are guarded.
pub(super) fn bwraps() -> impl Iterator<Item = &'static Bwrap> {
    BWRAPS.get().into_iter().flatten()
}

/// Whether a writer of `folder` could have chosen `pin`: the walk to it ended
/// there, or passed through.
fn chosen_in(folder: &RealPath, pin: &Pinned) -> bool {
    let trace = pin.trace();
    (trace.passed().iter().chain([trace.real()])).any(|at| folder.contains_folded(at))
}

/// The first bwrap that programs confined by `fs` could not have chosen.
fn bwrap_for(fs: &FsProjection) -> Result<&'static Bwrap, UnavailableFailure> {
    let write = fs.lists().map_or(&[][..], |lists| &lists.write);
    // `None` is everywhere: such a grant confines nothing by its paths.
    let written: Option<Vec<_>> = write.iter().map(FsAllow::real).collect();
    let written = written.unwrap_or_default();
    bwraps()
        .find(|(pin, _)| !written.iter().any(|at| chosen_in(at, pin)))
        .ok_or_else(|| {
            let passed: Vec<_> = bwraps()
                .map(|(pin, _)| crate::path::shown(pin.arg0()))
                .collect();
            if passed.is_empty() {
                UnavailableFailure::MissingBootPin(PinnedBinary::Bwrap)
            } else {
                UnavailableFailure::WritableBwrap(passed)
            }
        })
}

/// Append bwrap arguments without opening descriptors.
#[derive(Default)]
struct Options(Vec<OsString>);

impl Options {
    fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.0.push(arg.as_ref().to_owned());
        self
    }

    fn args(&mut self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> &mut Self {
        for arg in args {
            self.arg(arg);
        }
        self
    }
}

/// The launch binaries and the sandbox features available to them.
#[derive(Clone)]
pub(crate) struct Wrapper<'a> {
    pub(crate) bwrap: &'a Pinned,
    pub(crate) trampoline: &'a Pinned,
    pub(crate) host: SandboxFeatures,
}

impl Wrapper<'static> {
    /// The boot pins for a launch under `fs`.
    pub(crate) fn of_process(fs: &FsProjection) -> Result<Self, LaunchFailure> {
        let bwrap = bwrap_for(fs).map_err(LaunchFailure::Unavailable)?;
        let trampoline = super::reexec::own().map_err(LaunchFailure::Pin)?;
        let host = SandboxFeatures::of(bwrap, trampoline).map_err(LaunchFailure::Unavailable)?;
        Ok(Self {
            bwrap: &bwrap.0,
            trampoline,
            host,
        })
    }
}

/// bwrap's sealed `--args` parcel carries options only. The pinned trampoline
/// and its warrant, report and payload stream slots are passed in argv, its
/// `argv[0]` being `tool` where it runs one.
#[allow(
    clippy::too_many_arguments,
    reason = "each is an independent part of one launch"
)]
pub(crate) fn bwrap_command(
    wrapper: &Wrapper<'_>,
    shown: MountPlan,
    mut fds: FdPlan,
    mut slots: Slots,
    tool: Option<&str>,
    policy: &SandboxProjection,
    chdir: Option<&CwdPath>,
    ownership: Ownership,
) -> Result<
    (
        Command,
        crate::process::launch::WrapperStdio,
        std::fs::File,
        crate::process::launch::setup::Evidence,
    ),
    Error,
> {
    let (streams, diagnostics, stream_slots) = fds
        .streams()
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    slots.streams = Some(stream_slots);
    let binds = Binds::open(wrapper, shown, &mut fds).map_err(refused)?;
    let mut lend_parcel = |name: &str, bytes: &[u8], role: ParcelRole| {
        let parcel = parcel(name, bytes, &role)?;
        fds.lend(parcel.as_fd(), role)
    };
    let seccomp = seccomp_programs()
        .map_err(|e| refused(LaunchFailure::Filter(e)))?
        .into_iter()
        .map(|program| lend_parcel("ral-seccomp", &program, ParcelRole::Seccomp))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    // Where nothing is masked, a GPU that cannot be found is only not shown.
    let masks_gpu = policy.gpu_withheld && matches!(policy.fs, FsProjection::Unrestricted);
    let gpu = match GpuNodes::discover() {
        Err(e) if masks_gpu => return Err(refused(LaunchFailure::Projection(e))),
        found => found.unwrap_or_default(),
    };
    let options = bwrap_argv(
        policy,
        chdir,
        ownership,
        &wrapper.host,
        &binds,
        &gpu,
        &seccomp,
    )
    .map_err(|e| refused(LaunchFailure::Projection(e)))?;
    let mut bytes = Vec::new();
    for (index, option) in options.iter().enumerate() {
        if option.as_bytes().contains(&0) {
            let nul = WarrantFailure::BwrapOptionNul(index.into());
            return Err(refused(LaunchFailure::Warrant(nul)));
        }
        bytes.extend_from_slice(option.as_bytes());
        bytes.push(0);
    }
    let args = lend_parcel("ral-bwrap-args", &bytes, ParcelRole::BwrapArgs)
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let trampoline = fds
        .lend(wrapper.trampoline.fd(), ParcelRole::Trampoline)
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let mut c = wrapper.bwrap.command();
    c.args(["--args", &args.to_string()]);
    if let Some(tool) = tool {
        c.args(["--argv0", tool]);
    }
    c.arg("--")
        .arg(crate::path::proc_fd_path(trampoline.fd()))
        .args(slots.argv());
    let mut evidence = crate::process::launch::setup::Evidence::new().map_err(|e| {
        crate::process::launch::prepare_io(crate::fact::PrepareStep::ReadinessMark, &e)
    })?;
    fds.install(&mut c, &mut evidence);
    Ok((c, streams, diagnostics, evidence))
}

/// Render the prepared bind slots by layer, then mask every shown name of
/// each deny, including resolved targets. Reject a deny covering `/proc`
/// (needed to exec the trampoline) or `chdir`. [`bwrap_command`] lends the
/// bind and seccomp slots. Path-based exec restrictions apply via [`landlock`].
///
/// `chdir` is the logical cwd; `None` leaves bwrap at the namespace root.
/// Kept launches use `--die-with-parent`; detached launches keep the same
/// confinement without it. Rendering checks the real cwd against denies and
/// checks for existing device nodes when using the fallback `/dev`.
pub(crate) fn bwrap_argv(
    policy: &SandboxProjection,
    chdir: Option<&CwdPath>,
    ownership: Ownership,
    host: &SandboxFeatures,
    binds: &Binds,
    gpu: &GpuNodes,
    seccomp: &[FdSlot],
) -> Result<Vec<OsString>, ProjectionFailure> {
    let mut c = Options::default();
    c.arg("--new-session");
    c.args(["--unshare-ipc", "--unshare-uts"]);
    if host.private_pids {
        c.arg("--unshare-pid");
    }
    if host.private_cgroup {
        c.arg("--unshare-cgroup");
    }
    if ownership == Ownership::Kept {
        c.arg("--die-with-parent");
    }
    if policy.offline {
        c.arg("--unshare-net");
    }
    if let Some(dir) = chdir {
        c.arg("--chdir").arg(dir.as_path());
    }
    match &policy.fs {
        FsProjection::Restricted(_) => {
            // Before the prefix binds: a write prefix under `/tmp` lands inside it.
            c.args(["--tmpfs", "/tmp"]);
            // Supply an empty unwritable cwd before binds that may cover it.
            // The namespace already supplies `/` and `/tmp`.
            if let Some(dir) =
                chdir.filter(|dir| !matches!(dir.as_path().as_os_str().as_bytes(), b"/" | b"/tmp"))
            {
                c.args(["--perms", "0555", "--tmpfs"]).arg(dir.as_path());
            }
            binds.render(&mut c, Layer::Shown);
            // Pin after the binds and before the masks so all stay effective.
            binds.render(&mut c, Layer::Spine);
            // Over the pins, which are writable.
            binds.render(&mut c, Layer::Unwritable);
            // After the binds, or a prefix of `/` or `/proc` re-binds the host's over these.
            c.args(["--proc", "/proc"]);
            render_dev(&mut c, host);
            if !policy.gpu_withheld {
                gpu.admit(&mut c);
            }
        }
        FsProjection::Unrestricted => {
            // Overlay `/proc`: fresh under `--unshare-pid`, the host's otherwise.
            // `--bind` would skip device nodes.
            c.args(["--dev-bind", "/", "/"]);
            c.args(["--proc", "/proc"]);
            if policy.gpu_withheld {
                gpu.withhold(&mut c);
            }
        }
    }
    binds.render(&mut c, Layer::Over);
    // Masks go on after every bind: last mount wins.
    if !binds.denies.is_empty() {
        // Check stored mount names. Let bwrap reject an unresolved cwd.
        let cwd = chdir.and_then(|dir| {
            Some((
                dir,
                RealPath::of(&LexicalPath::absolute(dir.as_path())?).ok()?,
            ))
        });
        for deny in &binds.denies {
            if let Some((dir, at)) = &cwd
                && deny.name.holds_position(at)
            {
                return Err(ProjectionFailure::HiddenWorkingDirectory {
                    cwd: crate::path::shown(dir.as_path()),
                    exclusion: deny.name.as_str().to_owned(),
                });
            }
            for name in binds.names(&deny.name) {
                if name.holds_spelled("/proc") {
                    return Err(ProjectionFailure::ProcExcluded(name.as_str().to_owned()));
                }
                deny.mask.render(&mut c, name.as_str());
            }
        }
    }
    for program in seccomp {
        c.args(["--add-seccomp-fd", &program.to_string()]);
    }
    Ok(c.0)
}

/// Stack filters with `--add-seccomp-fd`, which excludes `--seccomp`.
/// The kernel keeps the most severe result regardless of slot order.
/// Filters are supplied on x86-64 and aarch64.
pub(crate) fn seccomp_programs() -> Result<Vec<Vec<u8>>, FilterFailure> {
    #[cfg(seccomp)]
    {
        seccomp::confinement_programs().map(|programs| programs.iter().map(serialise).collect())
    }
    #[cfg(not(seccomp))]
    {
        Ok(Vec::new())
    }
}

/// Encode eight bytes per BPF instruction.
#[cfg(seccomp)]
fn serialise(prog: seccompiler::BpfProgramRef<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(prog.len() * 8);
    for insn in prog {
        out.extend_from_slice(&insn.code.to_le_bytes());
        out.push(insn.jt);
        out.push(insn.jf);
        out.extend_from_slice(&insn.k.to_le_bytes());
    }
    out
}

/// The envelope's `/dev`: bwrap's `--dev`, or its shape by hand where the
/// host refuses a fresh devpts.
///
/// The fallback omits devpts to avoid exposing host terminals. It keeps
/// inherited terminals but cannot allocate new ones. Skip absent nodes.
fn render_dev(c: &mut Options, host: &SandboxFeatures) {
    if host.virtual_dev {
        c.args(["--dev", "/dev"]);
        return;
    }
    c.args(["--tmpfs", "/dev"]);
    for node in [
        "/dev/null",
        "/dev/zero",
        "/dev/full",
        "/dev/random",
        "/dev/urandom",
        "/dev/tty",
    ] {
        if crate::path::exists(node) {
            c.args(["--dev-bind", node, node]);
        }
    }
    c.args(["--symlink", "/proc/self/fd", "/dev/fd"]);
    for (fd, name) in ["/dev/stdin", "/dev/stdout", "/dev/stderr"]
        .into_iter()
        .enumerate()
    {
        c.args(["--symlink", &format!("/proc/self/fd/{fd}"), name]);
    }
    // After `/dev`'s tmpfs, or it is buried.
    c.args(["--tmpfs", "/dev/shm"]);
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
