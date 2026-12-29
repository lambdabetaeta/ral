//! The process launch, wait and jail sites: see `lint/site.rs`.

use crate::site::Site;

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(in crate::process) enum Silent {
    /// Anonymous pipe creation under the spawn lock's shared side until CLOEXEC.
    CloexecPipe,
    /// Anonymous socketpair creation under the spawn lock's shared side until CLOEXEC.
    #[cfg(unix)]
    CloexecSocketpair,
    /// Child creation under the spawn lock. The caller records the exec.
    ForkSpawn,
    /// Bare fork for detach's intermediate or a supervised bundled tool.
    /// The caller records the exec.
    #[cfg(unix)]
    Fork,
    /// Non-Unix wait for an already launched child.
    #[cfg(not(unix))]
    StatusWait,
    /// Blocking wait after a confirmed kill, including for a stopped child.
    ChildReap,
    /// `/dev/tty`, opened in a forked child only to give it up; no I/O.
    #[cfg(unix)]
    WithheldTerminal,
    /// Abort when the reaper loses its wake pipe; SIGCHLD cannot wake it.
    #[cfg(unix)]
    ReaperWakeLost,
    /// Abort when a thread cannot give up the root it took back.
    #[cfg(target_os = "linux")]
    RootKept,
    /// A throwaway socket to bring up the jail's private loopback; no peer I/O.
    #[cfg(seccomp)]
    JailLoopbackSocket,
    /// Open a fixed place that the jail's Landlock layer names; no model I/O.
    #[cfg(seccomp)]
    JailLayerPlace,
    /// Mark inherited descriptors before jailed exec; no model I/O.
    #[cfg(seccomp)]
    JailDescriptorMark,
    /// Open ral's guest cgroups or their control files for placement and teardown.
    #[cfg(target_os = "linux")]
    DomainOpen,
    /// Create a leaf named by the session's counter in its held directory.
    #[cfg(target_os = "linux")]
    DomainMake,
    /// Remove a session leaf after observing it empty; the kernel rejects live leaves.
    #[cfg(target_os = "linux")]
    DomainRemove,
    /// `/proc/self/cgroup` for ral's placement and `/proc/<pid>/comm` for
    /// retained-process notices.
    #[cfg(target_os = "linux")]
    DomainProc,
    /// Signal ral's launch group through its leader's pidfd, or probe support
    /// for `PIDFD_SIGNAL_PROCESS_GROUP` with signal 0.
    #[cfg(target_os = "linux")]
    GroupPidfdSignal,
}

impl Site for Silent {}

/// Sites that raise a card.
#[cfg(not(windows))]
#[derive(Clone, Copy)]
pub(in crate::process) enum Audited {
    /// External exec, recorded with the rendered argv and status.
    ProcessLaunch,
}

#[cfg(not(windows))]
impl Site for Audited {}
