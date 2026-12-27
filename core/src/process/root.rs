//! The root that a guest's engine gives up, and takes back for one act.

use super::site::Silent;
use crate::site::site;
use rustix::io::Errno;
use rustix::process::Uid;
use rustix::thread::set_thread_res_uid;

/// The engine's real uid, which no command has: the kernel judges a signal by
/// it, and counts tasks by it. Files are the effective uid's.
#[cfg(seccomp)]
const ENGINE_ID: u32 = guest_abi::layout::GUEST_ID + 1;

/// Turn every thread into the work user by its effective uid, with root left as
/// the saved uid alone.
///
/// # Errors
/// The kernel's refusal, as of a process that is not root.
#[cfg(seccomp)]
pub(in crate::process) fn shed() -> std::io::Result<()> {
    use guest_abi::layout::GUEST_ID;
    // The C library's wrappers change all threads. Uid last: it takes the right
    // to change the others.
    // SAFETY: integer arguments, and no groups.
    let refused = unsafe {
        libc::setgroups(0, std::ptr::null()) < 0
            || libc::setresgid(GUEST_ID, GUEST_ID, GUEST_ID) < 0
            || libc::setresuid(ENGINE_ID, GUEST_ID, 0) < 0
    };
    if refused {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The effective uid, where root was [`shed`].
fn worker() -> Option<Uid> {
    let (mut real, mut effective, mut saved) = (0, 0, 0);
    // SAFETY: three live out-pointers, the call's only way to fail.
    unsafe { libc::getresuid(&raw mut real, &raw mut effective, &raw mut saved) };
    (effective != 0 && saved == 0).then(|| Uid::from_raw(effective))
}

/// Keep the engine's own uid alone, for good: a child of ral's own, outside the
/// jail. Async-signal-safe.
pub(in crate::process) fn leave() -> Result<(), Errno> {
    let own = rustix::process::getuid();
    worker().map_or(Ok(()), |_| set_thread_res_uid(own, own, own))
}

/// The effective uid of a thread that [`shed`] root.
pub(in crate::process) struct DroppedRootUid(Uid);

fn become_effective(uid: Uid) -> Result<(), Errno> {
    set_thread_res_uid(None::<Uid>, uid, None::<Uid>)
}

/// Take a saved root back, in this thread alone and until the value drops;
/// `None` where none was shed. Async-signal-safe, as is the drop.
pub(in crate::process) fn regain() -> Result<Option<DroppedRootUid>, Errno> {
    let Some(worker) = worker() else {
        return Ok(None);
    };
    become_effective(Uid::ROOT)?;
    Ok(Some(DroppedRootUid(worker)))
}

/// `act`, by this thread as root if the engine shed it. `act` starts no thread,
/// which would keep root, and does no more than its system call.
///
/// # Errors
/// `act`'s, or the kernel's refusal of root.
pub(in crate::process) fn as_root<T, E: From<Errno>>(
    act: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let _back = regain()?;
    act()
}

/// Shed root again. A thread that cannot would run the script as root, so the
/// process ends, before anything that could block.
impl Drop for DroppedRootUid {
    fn drop(&mut self) {
        if become_effective(self.0).is_err() {
            site!(Silent::RootKept, std::process::abort());
        }
    }
}

#[cfg(all(test, seccomp))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
