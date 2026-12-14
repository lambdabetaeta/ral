//! Linux sandbox: the bubblewrap (`bwrap`) options that confine one external
//! child.  bwrap is never the payload: its monitor clones a process that
//! `setsid`s (`--new-session`) and then, as the pid namespace's init, forks
//! the payload or, with no namespace, becomes it; that pid is the group of
//! everything inside — the group ral addresses, through the pidfd a kept
//! launch's trampoline hands over on its report; the monitor leads an inert
//! group nobody signals.
//! The envelope is the child's whole world on every projection: own ipc and uts
//! namespaces, a cgroup namespace with `/sys/fs/cgroup` re-rooted on it and a
//! pid namespace with a fresh `/proc` where the host can build them
//! ([`HostEnvelope`]), the [`seccomp`] deny-set on x86-64 and aarch64.
//! bwrap has no endpoint filter — `--unshare-net` drops the network namespace
//! whole — so `SandboxProjection::net` is one veto, not a list.
//!
//! Every object the envelope shows is opened here, never through a symlink,
//! and mounted by that handle ([`Binds`]): bwrap resolves no source name, so
//! a name swapped for a symlink after the grant was rendered shows nothing
//! it did not name.  The GPU's nodes and sysfs are the exception, bound by
//! name as `/dev`'s own nodes are ([`gpu`]).  Each directory that holds a
//! deny in place is bound onto its own name ([`Layer::Spine`]), so no
//! confined child moves the deny's object to a name no deny covers.
//!
//! The payload is always ral's own trampoline (`super::launch`), which enters
//! the [`landlock`] ruleset it inherits and only then runs the target, as a
//! child it supervises so as to report its exact end, which bwrap would fold
//! into an exit status: that order is forced, a Landlock domain handling any
//! fs right forbidding the `mount(2)` bwrap opens with.

mod gpu;
mod host;
pub(crate) mod landlock;
pub(crate) mod payload;
pub(crate) mod seccomp;
mod shown;

use gpu::GpuNodes;
use host::Builds;
pub(crate) use host::HostEnvelope;
use shown::Layer;
pub(crate) use shown::{Binds, Shown};

use super::launch::refused;
use super::reexec::Pinned;
use super::warrant::{Handoff, Slot, Slots, nul_terminated, parcel};
use super::{FsProjection, RenderedProjection};
use crate::error::Error;
use crate::fact::{
    BinaryRole, FilterFailure, LaunchFailure, ParcelRole, ProjectionFailure,
    ProjectionFailureHiddenWorkingDirectory, ProjectionFailureProcExcluded, UnavailableFailure,
    UnavailableFailureBwrapProbe, WarrantField,
};
use crate::path::{CwdPath, LexicalPath, RealPath};
use crate::process::Ownership;
use std::ffi::{OsStr, OsString};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;
use std::sync::OnceLock;

/// The bubblewrap binary's name: what [`pin_envelope`] walks `PATH` for,
/// and what a message calls it.  Never handed to `exec` — every launch goes
/// through the [`Pinned`] envelope.
pub(super) const BWRAP: &str = "bwrap";

static ENVELOPE: OnceLock<Pinned> = OnceLock::new();

/// Pin bwrap for the rest of the process's life, found on the `PATH` this
/// process was started with — never a shell's, none exists yet — and only in
/// its absolute entries.  Idempotent, and silent where bwrap is absent:
/// [`envelope`] says so at the first launch that needs it.
pub(super) fn pin_envelope() {
    if ENVELOPE.get().is_some() {
        return;
    }
    let host_path = crate::host::var_os("PATH").unwrap_or_default();
    let located = crate::path::locate_in(BWRAP, crate::path::path_dirs(&host_path, None));
    if let Some(pinned) = located.and_then(Pinned::open) {
        let _ = ENVELOPE.set(pinned);
    }
}

/// The pinned envelope, or why this host has none.
pub(super) fn envelope() -> Result<&'static Pinned, UnavailableFailure> {
    ENVELOPE
        .get()
        .ok_or(UnavailableFailure::MissingBootPin(BinaryRole::Bwrap))
}

/// bwrap's options as they are built: [`Command`]'s two appenders, and
/// nothing that could open a descriptor.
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

/// One launch's envelope: the pinned bwrap, the pinned trampoline it runs,
/// and what this host lets it build.
#[derive(Clone)]
pub(crate) struct Envelope<'a> {
    pub(crate) bwrap: &'a Pinned,
    pub(crate) trampoline: &'a Pinned,
    pub(crate) host: HostEnvelope,
}

impl Envelope<'static> {
    /// The boot-pinned bwrap running the boot-pinned trampoline, on this host
    /// as probed.  The probe costs 2-4 ms a spawn and no answer changes under
    /// a running ral, so it runs once: the pins are process-global.
    pub(crate) fn of_process() -> Result<Self, LaunchFailure> {
        static HOST: OnceLock<HostEnvelope> = OnceLock::new();
        let bwrap = envelope().map_err(LaunchFailure::Unavailable)?;
        let trampoline = super::reexec::own().map_err(LaunchFailure::Pin)?;
        let host = HOST.get_or_init(|| HostEnvelope::probe(bwrap, trampoline));
        Ok(Self {
            bwrap,
            trampoline,
            host: host.clone(),
        })
    }
}

/// The [`Command`] that runs `env`'s trampoline confined under `policy`:
/// `bwrap --args <a> -- /proc/self/fd/<t> --warrant <w> <r> <in> <out> <err>`, every
/// descriptor lent to `handoff` and named by its slot: the options in a
/// sealed parcel, ral's pin, the seccomp programs and every bind's handle,
/// beside the caller's (the warrant and report, at `slots`, and the Landlock
/// ruleset).  bwrap takes options alone from `--args`, so the payload rides
/// its argv, and runs the pinned inode whatever now holds its name.
/// `shown` is the plan the Landlock ruleset was built against, binds and
/// masks alike.
///
/// The second element reserves stream slots for the launch's early capture
/// hook.  Refused under a bwrap that builds no envelope or cannot mount by
/// descriptor.
pub(crate) fn bwrap_command(
    env: &Envelope<'_>,
    shown: Shown,
    mut handoff: Handoff,
    mut slots: Slots,
    policy: &RenderedProjection,
    chdir: Option<&CwdPath>,
    ownership: Ownership,
) -> Result<
    (
        Command,
        crate::process::launch::EnvelopeStdio,
        crate::process::launch::setup::Evidence,
    ),
    Error,
> {
    if let Builds::Nothing(why) = &env.host.builds {
        return Err(refused(LaunchFailure::Unavailable(
            UnavailableFailure::BwrapProbe(UnavailableFailureBwrapProbe {
                binary: crate::path::shown(env.bwrap.arg0()),
                cause: why.clone(),
            }),
        )));
    }
    let (stdio, streams) = handoff
        .streams()
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    slots.streams = Some(streams);
    let binds = Binds::open(env, shown, &mut handoff).map_err(refused)?;
    let mut lend_parcel = |name: &str, bytes: &[u8], role: ParcelRole| {
        let parcel = parcel(name, bytes, &role)?;
        handoff.lend(parcel.as_fd(), role)
    };
    let seccomp = seccomp_programs()
        .map_err(|e| refused(LaunchFailure::Filter(e)))?
        .into_iter()
        .map(|program| lend_parcel("ral-seccomp", &program, ParcelRole::Seccomp))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let options = bwrap_argv(
        policy,
        chdir,
        ownership,
        &env.host,
        &binds,
        &GpuNodes::discover(),
        &seccomp,
    )
    .map_err(|e| refused(LaunchFailure::Projection(e)))?;
    let bytes = nul_terminated(
        options
            .iter()
            .enumerate()
            .map(|(i, arg)| (WarrantField::BwrapOption(i.into()), arg.as_bytes())),
    )
    .map_err(|e| refused(LaunchFailure::Warrant(e)))?;
    let args = lend_parcel("ral-bwrap-args", &bytes, ParcelRole::BwrapArgs)
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let trampoline = handoff
        .lend(env.trampoline.fd(), ParcelRole::Trampoline)
        .map_err(|e| refused(LaunchFailure::Parcel(e)))?;
    let mut c = env.bwrap.command();
    c.args(["--args", &args.to_string(), "--"])
        .arg(crate::path::proc_fd_path(trampoline.fd()))
        .args(slots.argv());
    let mut evidence = crate::process::launch::setup::Evidence::new().map_err(|e| {
        crate::process::launch::prepare_io(
            crate::fact::PrepareStep::ReadinessMark,
            crate::fact::PrepareSubject::Child,
            &e,
        )
    })?;
    handoff.install(&mut c, &mut evidence);
    Ok((c, stdio, evidence))
}

/// The bwrap options that confine a payload under `policy`: `binds` by
/// slot, layer by layer, and their denies masked last, as planned, at every
/// name a bind shows them; a deny hiding `/proc`, which bwrap execs the trampoline
/// through, is refused, as is one holding `chdir`, which no mask lets bwrap
/// enter.  Descriptors appear by slot number alone, one
/// `--add-seccomp-fd` per slot of `seccomp`; [`bwrap_command`] lends them.
///
/// Every name is taken from `policy`, rendered, so a rule lands on each
/// spelling the kernel might present rather than on the one the grant author
/// happened to write — a deny naming a symlink masks the target the resolved
/// twin names.  `policy.exec` reaches the options not at all: bwrap filters
/// mounts and syscalls, not exec by path, so [`landlock`] builds its ruleset
/// in the host, and the payload enters it *inside* this envelope.
///
/// `chdir` is the in-sandbox cwd — bwrap starts the child in its
/// mount-namespace root — so a per-command launch passes the target's
/// logical cwd; a launch with none to carry passes `None`.
///
/// A launch the session keeps dies with it (`--die-with-parent`).  A
/// surrendered (detached) one must not: the survivor outlives us.  Its
/// trampoline hands over no group either, which is the warrant's business,
/// not bwrap's.  Confinement itself — the mounts, the seccomp filter — is
/// otherwise identical.
///
/// `host`, `gpu` and descriptors are data, so a test can assert options for a
/// host it is not running on.  The disk is read for two things only: the
/// real name of `chdir`, against the denies, and, without a virtual `/dev`,
/// which device nodes exist.  Each deny's shape was read once, into [`Shown`].
pub(crate) fn bwrap_argv(
    policy: &RenderedProjection,
    chdir: Option<&CwdPath>,
    ownership: Ownership,
    host: &HostEnvelope,
    binds: &Binds,
    gpu: &GpuNodes,
    seccomp: &[Slot],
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
    if policy.net.is_some() {
        c.arg("--unshare-net");
    }
    if let Some(dir) = chdir {
        c.arg("--chdir").arg(dir.as_path());
    }
    match &policy.fs {
        FsProjection::Restricted(_) => {
            // Before the prefix binds: a write prefix under `/tmp` lands inside it.
            c.args(["--tmpfs", "/tmp"]);
            // `--chdir` needs a directory to enter: a cwd outside the grant gets
            // an empty unwritable one, as macOS leaves it unreadable.  Before the
            // binds, which may hide it; `/` and `/tmp` are the envelope's own.
            if let Some(dir) =
                chdir.filter(|dir| !matches!(dir.as_path().as_os_str().as_bytes(), b"/" | b"/tmp"))
            {
                c.args(["--perms", "0555", "--tmpfs"]).arg(dir.as_path());
            }
            binds.render(&mut c, Layer::Shown);
            // After the binds it pins, before every mask: a bind shows the
            // host's tree, so a pin of `p` laid after `p/secret`'s mask buries it.
            binds.render(&mut c, Layer::Spine);
            // After the binds, or a prefix of `/` or `/proc` re-binds the host's over these.
            c.args(["--proc", "/proc"]);
            render_dev(&mut c, host);
            if policy.gpu.is_none() {
                gpu.admit(&mut c);
            }
        }
        FsProjection::Unrestricted => {
            // `--bind` would skip device nodes.  `/proc` goes over the root:
            // a fresh table under `--unshare-pid`, the host's bound without,
            // so `/proc/self` is the payload's own either way.
            c.args(["--dev-bind", "/", "/"]);
            c.args(["--proc", "/proc"]);
            if policy.gpu.is_some() {
                gpu.withhold(&mut c);
            }
        }
    }
    binds.render(&mut c, Layer::Over);
    // Masks go on after every bind: last mount wins.
    if !binds.denies.is_empty() {
        // By stored name, where a mask lands, not folded as an exclusion is;
        // a cwd that resolves nowhere is left to bwrap's `--chdir`.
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
                return Err(ProjectionFailure::HiddenWorkingDirectory(
                    ProjectionFailureHiddenWorkingDirectory {
                        cwd: crate::path::shown(dir.as_path()),
                        exclusion: deny.name.as_str().to_owned(),
                    },
                ));
            }
            for name in binds.names(&deny.name) {
                if name.holds_spelled("/proc") {
                    return Err(ProjectionFailure::ProcExcluded(
                        ProjectionFailureProcExcluded {
                            exclusion: name.as_str().to_owned(),
                        },
                    ));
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

/// The envelope's seccomp programs, each stacked by its own
/// `--add-seccomp-fd` (bwrap refuses that beside `--seccomp`): the kernel
/// applies every installed filter and keeps the most severe result, so which
/// program lands on which slot carries no meaning.  None off the two arches
/// the deny-set is compiled for.
pub(crate) fn seccomp_programs() -> Result<Vec<Vec<u8>>, FilterFailure> {
    #[cfg(seccomp)]
    {
        seccomp::Filter::envelope_programs()
            .map(|programs| programs.iter().map(serialise).collect())
            .map_err(FilterFailure::from)
    }
    #[cfg(not(seccomp))]
    {
        Ok(Vec::new())
    }
}

/// Eight bytes per instruction, without a layout-dependent cast.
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
/// By hand there is no devpts: the payload keeps the terminals it inherits
/// and allocates none, as any view of the host's shared devpts leaks host
/// terminals.  An absent node is dropped: binding one costs the launch.
fn render_dev(c: &mut Options, host: &HostEnvelope) {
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
