//! Boot pins select sandbox executables independently of the session's PATH.
//! Linux execs bwrap and the trampoline via `/proc/self/fd`. macOS execs the
//! trampoline by path after a pre-spawn identity check: devfs entries lack
//! execute permission. Windows applies confinement in the parent's spawn.

use crate::Role;
use crate::fact::PinCause;
#[cfg(unix)]
use crate::fact::{PinFailure, PinnedBinary};
#[cfg(unix)]
use crate::path::ObjectId;
use crate::path::{LeafMode, LexicalPath, Located, Trace, walk};
#[cfg(unix)]
use crate::site::{Silent, site};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// An executable selected before shell boot.
pub(super) struct Pinned {
    arg0: PathBuf,
    /// The object reached by `arg0` at pin time.
    trace: Trace,
    /// The identity of that leaf, independent of its current name.
    #[cfg(unix)]
    id: ObjectId,
    /// Keep the boot inode open with `CLOEXEC`. `execve` opens it before
    /// closing the fd; a shebang interpreter cannot reopen it afterwards.
    #[cfg(target_os = "linux")]
    fd: std::os::fd::OwnedFd,
}

impl Pinned {
    /// Pin the executable at `arg0` for the rest of the process's life;
    /// `None` on any failure, which every caller reads as "unpinned".
    pub(super) fn open(arg0: PathBuf) -> Option<Self> {
        let trace = reach(&arg0).ok()?.trace().clone();
        #[cfg(unix)]
        let id = trace.leaf_id()?;
        #[cfg(not(unix))]
        trace.leaf_id()?;
        #[cfg(target_os = "linux")]
        let fd = {
            let file = site!(Silent::PinOpen, std::fs::File::open(&arg0)).ok()?;
            // The file opened must be the object `trace` holds.
            (ObjectId::of(&file).ok() == Some(id)).then(|| std::os::fd::OwnedFd::from(file))?
        };
        Some(Self {
            arg0,
            trace,
            #[cfg(unix)]
            id,
            #[cfg(target_os = "linux")]
            fd,
        })
    }

    /// What the pinned name reached when it was pinned.
    pub(crate) fn trace(&self) -> &Trace {
        &self.trace
    }

    /// The on-disk path the pin was taken from: `argv[0]` of every exec
    /// `Self::command` builds.
    pub(super) fn arg0(&self) -> &Path {
        &self.arg0
    }

    /// Build a command with the on-disk `argv[0]` and an absolute executable
    /// path (`/proc/self/fd/<N>` on Linux), independent of `PATH`.
    #[cfg(unix)]
    pub(super) fn command(&self) -> std::process::Command {
        use std::os::unix::process::CommandExt;
        #[cfg(target_os = "linux")]
        let program = self.proc_path();
        #[cfg(not(target_os = "linux"))]
        let program = self.arg0.clone();
        let mut cmd = site!(Silent::PinnedExec, std::process::Command::new(program));
        cmd.arg0(&self.arg0);
        cmd
    }

    /// The pinned descriptor's slot name.
    #[cfg(target_os = "linux")]
    fn proc_path(&self) -> PathBuf {
        use std::os::fd::AsRawFd;
        crate::path::proc_fd_path(self.fd.as_raw_fd())
    }

    /// The pinned inode's current name for a bind mount, or `None` if unlinked.
    #[cfg(target_os = "linux")]
    pub(super) fn names(&self) -> std::io::Result<Option<PathBuf>> {
        let name = site!(Silent::PinLocate, std::fs::read_link(self.proc_path()))?;
        // Check the link count after readlink to handle a concurrent unlink.
        Ok((rustix::fs::fstat(self.fd())?.st_nlink > 0).then_some(name))
    }

    /// The pinned inode's open descriptor.
    #[cfg(target_os = "linux")]
    pub(super) fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        self.fd.as_fd()
    }

    /// The held object's identity, independent of its current name.
    #[cfg(unix)]
    pub(super) fn object_id(&self) -> ObjectId {
        self.id
    }

    /// Check the current identity before a macOS path-based exec.
    #[cfg(target_os = "macos")]
    pub(super) fn verify(&self) -> Result<(), PinFailure> {
        let failure = |cause| PinFailure {
            role: PinnedBinary::Ral,
            spelling: Some(crate::path::shown(self.arg0())),
            cause,
        };
        let reached = reach(self.arg0()).map_err(failure)?;
        if reached.trace().leaf_id() == Some(self.object_id()) {
            Ok(())
        } else {
            Err(failure(PinCause::ChangedIdentity))
        }
    }
}

/// Where the absolute name `arg0` leads now.
fn reach(arg0: &Path) -> Result<Located, PinCause> {
    let at = LexicalPath::absolute(arg0).ok_or(PinCause::RelativePath)?;
    walk(&at, LeafMode::Follow)
        .map_err(|e| PinCause::VerificationWalk(Box::new(crate::io::failure(&e))))
}

pub(super) static OWN: OnceLock<Pinned> = OnceLock::new();

/// The object reached by ral's own boot pin, if present.
pub(crate) fn own_binary() -> Option<&'static Trace> {
    OWN.get().map(Pinned::trace)
}

/// The path ral's own binary was pinned from at boot, for a guard that names
/// it; `None` while unpinned.
pub fn pinned_arg0() -> Option<&'static Path> {
    OWN.get().map(Pinned::arg0)
}

/// Require ral's boot pin for a sandboxed re-exec.
#[cfg(unix)]
pub(super) fn own() -> Result<&'static Pinned, PinFailure> {
    OWN.get().ok_or(PinFailure {
        role: PinnedBinary::Ral,
        spelling: None,
        cause: PinCause::Unavailable,
    })
}

/// This binary re-exec'd in `role`, through the boot pin when there is one, so
/// a helper stays bound to the boot-time build even if the on-disk path is
/// swapped.
#[cfg(unix)]
pub(crate) fn launch(role: Role) -> std::io::Result<crate::process::Launch> {
    let mut cmd = if let Some(own) = OWN.get() {
        own.command()
    } else {
        site!(
            Silent::SelfReexec,
            std::process::Command::new(std::env::current_exe()?)
        )
    };
    cmd.arg(role.flag());
    Ok(crate::process::Launch::from_command(cmd))
}

/// Windows helper re-exec uses the live `current_exe` path; its referent can
/// change before exec.
#[cfg(windows)]
pub(crate) fn launch(role: Role) -> std::io::Result<crate::process::Launch> {
    let mut cmd = crate::process::Launch::new(std::env::current_exe()?);
    cmd.arg(role.flag());
    Ok(cmd)
}

/// Pin our own executable for the rest of the process's life.
///
/// Idempotent, and silent on failure: unpinned, the unconfined helpers still
/// run, since [`launch`] falls back to the live `current_exe`, but
/// a sandboxed launch is refused (`own`).
pub(super) fn pin_self() {
    if OWN.get().is_some() {
        return;
    }
    let Ok(arg0) = std::env::current_exe() else {
        return;
    };
    if let Some(pinned) = Pinned::open(arg0) {
        let _ = OWN.set(pinned);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod pin_cause_tests {
    use super::*;

    #[test]
    fn relative_pin_names_are_typed_before_any_walk() {
        assert!(matches!(
            reach(Path::new("ral")),
            Err(PinCause::RelativePath)
        ));
    }
}
