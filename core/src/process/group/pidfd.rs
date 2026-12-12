//! Process-group pidfds: signalling a group by the identity of its original leader.
//!
//! Linux frees a pid's number at reap even while a pidfd holds the process, so
//! a group held this way is signalled through `PIDFD_SIGNAL_PROCESS_GROUP`
//! (Linux 6.9), never through `kill`.

use std::io;
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, OwnedFd};
use std::sync::LazyLock;

use rustix::process::{PidfdFlags, getpgrp, getpid, pidfd_open};

use crate::fact::{GroupHandshakeFailure, KernelFeatureFailure, OsFailure};
use crate::process::Signal;
use crate::process::site::Silent;
use crate::site::site;

/// An envelope's payload group, held by a pidfd on its original leader.
pub(crate) struct PayloadGroup(OwnedFd);

impl PayloadGroup {
    /// Admits `fd` only if the flagged signal 0 through it succeeds.
    ///
    /// # Errors
    /// [`GroupHandshakeFailure::NotAGroup`] with the kernel's refusal: `fd` is
    /// no pidfd, or no process is left in the group it names.
    pub(crate) fn received(fd: OwnedFd) -> Result<Self, GroupHandshakeFailure> {
        send(fd.as_fd(), 0).map_err(|e| GroupHandshakeFailure::NotAGroup(OsFailure::from(&e)))?;
        Ok(Self(fd))
    }

    /// Every member. `ESRCH`, an emptied group, is ignored.
    pub(crate) fn signal(&self, signal: Signal) {
        if let Err(e) = send(self.0.as_fd(), signal.number())
            && e.raw_os_error() != Some(libc::ESRCH)
        {
            crate::dbg_trace!("group", "pidfd group signal {signal} failed: {e}");
        }
    }
}

/// Whether this kernel signals a group through a pidfd: once per process, the
/// flagged signal 0 on a pidfd on ral itself.
///
/// # Errors
/// [`KernelFeatureFailure::GroupPidfd`] with the kernel's refusal: `EINVAL`
/// before Linux 6.9, or a seccomp filter's.
pub(crate) fn group_signalling() -> Result<(), KernelFeatureFailure> {
    static PROBED: LazyLock<Result<(), KernelFeatureFailure>> = LazyLock::new(|| {
        probe().map_err(|e| KernelFeatureFailure::GroupPidfd(OsFailure::from(&e)))
    });
    PROBED.clone()
}

fn probe() -> io::Result<()> {
    let own = pidfd_open(getpid(), PidfdFlags::empty())?;
    match send(own.as_fd(), 0) {
        // The flag was accepted; ral just leads no group.
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        sent => sent,
    }
}

/// A pidfd on the leader of the caller's own group, whose number the caller's
/// membership keeps from naming any other group meanwhile.
///
/// # Errors
/// The kernel's refusal of `pidfd_open`.
pub(crate) fn own_group() -> io::Result<OwnedFd> {
    pidfd_open(getpgrp(), PidfdFlags::empty()).map_err(io::Error::from)
}

/// `pidfd_send_signal(group, signal, NULL, PIDFD_SIGNAL_PROCESS_GROUP)`;
/// rustix's wrapper takes no flags.
fn send(group: BorrowedFd<'_>, signal: libc::c_int) -> io::Result<()> {
    // SAFETY: integer arguments and a null `siginfo`; `group` is open for the call.
    let sent = unsafe {
        site!(
            Silent::GroupPidfdSignal,
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                group.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                libc::PIDFD_SIGNAL_PROCESS_GROUP,
            )
        )
    };
    if sent == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
