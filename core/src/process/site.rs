//! The process launch, wait and jail sites: see `lint/site.rs`.

use crate::site::Site;

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(in crate::process) enum Silent {
    /// The one pipe constructor: `os_pipe::pipe` under the spawn lock's shared
    /// side, so a fork on another thread never inherits the window in which
    /// Apple has yet to set `CLOEXEC`.  It raises no card: an anonymous pipe
    /// names no object.
    CloexecPipe,
    /// The one socketpair constructor: `UnixStream::pair` under the spawn
    /// lock's shared side, closing the same window as `CloexecPipe`.  It
    /// raises no card: an anonymous socketpair names no object.
    #[cfg(unix)]
    CloexecSocketpair,
    /// Standard child creation: `Command::spawn` under the platform's spawn
    /// lock (Apple's exclusive fork side or Windows' inheritance mutex).
    /// `output` and `status` also spawn here. It raises no card: this is
    /// the lock, not the exec, and what is run is surfaced where its caller
    /// built it.
    ForkSpawn,
    /// The one bare `fork` ([`fn@crate::process::fork`]): detach's intermediate,
    /// forked in its spawn's hook, and the Linux trampoline's bundled tool,
    /// which runs ral's own code under its supervisor.  It raises no card:
    /// the exec card fired where the launch was built.
    #[cfg(unix)]
    Fork,
    /// `spawn_lock::wait`'s non-Unix wait, where stops do not exist (Unix
    /// waits through `fork::reap`).  It raises no card: it observes a child
    /// its caller already launched.
    #[cfg(not(unix))]
    StatusWait,
    /// The one raw `Child::wait` of `ChildHandle::reap`: the blocking reap
    /// after a confirmed `SIGKILL`, which terminates even a stopped process.
    /// Every other wait is the reaper's.  It raises no card: it observes no
    /// object a model named.
    ChildReap,
    /// The reaper's abort when its wake pipe fails (Unix).  Crashing beats any
    /// recovery: no child can be reaped any more, and `SIGCHLD` writes to a
    /// descriptor ral no longer owns, so a restart would watch nothing.  It
    /// raises no card: it observes no object a model named.
    #[cfg(unix)]
    ReaperWakeLost,
    /// A throwaway socket to bring up the jail's private loopback; no peer I/O.
    #[cfg(seccomp)]
    JailLoopbackSocket,
    /// Mark inherited descriptors before jailed exec; no model I/O.
    #[cfg(seccomp)]
    JailDescriptorMark,
    /// A cgroup of the guest's command tree, or one of its control files:
    /// the session or `detached` by the path init made it at, a leaf and its
    /// `cgroup.*`, `pids.*` and budget files relative to a held directory.
    /// It raises no card: ral's placement and teardown of its own commands,
    /// not model I/O.
    #[cfg(target_os = "linux")]
    DomainOpen,
    /// A session's leaf, `exec-<k>`, made on the held session directory.  It
    /// raises no card: the name is the session's own counter's, not model I/O.
    #[cfg(target_os = "linux")]
    DomainMake,
    /// A session's leaf, removed once observed empty.  The kernel refuses it
    /// while any member lives, so it raises no card: teardown, not model I/O.
    #[cfg(target_os = "linux")]
    DomainRemove,
    /// `/proc/self/cgroup`, read for the domain this ral runs in, and a
    /// remnant's `/proc/<pid>/comm`, read for its report.  It raises no card:
    /// ral's own placement, not model I/O.
    #[cfg(target_os = "linux")]
    DomainProc,
    /// `pidfd_send_signal` with `PIDFD_SIGNAL_PROCESS_GROUP`, which rustix's
    /// wrapper cannot pass: a group signalled by its original leader's pidfd,
    /// and the signal-0 probes that admit such a pidfd and ask whether the
    /// kernel takes the flag.  It raises no card: it signals ral's own
    /// launches, not an object a model named.
    #[cfg(target_os = "linux")]
    GroupPidfdSignal,
}

impl Site for Silent {}

/// Sites that raise a card.
#[cfg(not(windows))]
#[derive(Clone, Copy)]
pub(in crate::process) enum Surface {
    /// The external exec image, built at ral's owned launch boundary.  It
    /// raises an exec card: its `CommandRecord`, begun before and ended
    /// after the launch, carries the rendered argv and status.
    ProcessLaunch,
}

#[cfg(not(windows))]
impl Site for Surface {}
