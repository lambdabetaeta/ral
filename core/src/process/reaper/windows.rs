//! Windows reaper: a one-shot wait on the child's handle posts its exit.

use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, RegisterWaitForSingleObject, TerminateProcess, UnregisterWaitEx,
    WT_EXECUTELONGFUNCTION, WT_EXECUTEONLYONCE, WaitForSingleObject,
};

use crate::process::GroupHandle;
use crate::process::group::ConfinedJob;
use crate::process::outcome::{KILL_EXIT_CODE, WaitOutcome};
use crate::sync::LockExt as _;

/// Tells of the exit, once: whichever takes it, the callback or the drop of a
/// [`Watch`] that came before it, runs it.
type Telling = Mutex<Option<Box<dyn FnOnce() + Send>>>;

fn tell(telling: &Telling) {
    let told = telling.lock_ignore_poison().take();
    if let Some(told) = told {
        told();
    }
}

/// The thread pool calls this once the process handle signals.
unsafe extern "system" fn wait_callback(context: *mut core::ffi::c_void, _timed_out: bool) {
    // SAFETY: the `Watch` keeps it, and waits for this to return before it goes.
    tell(unsafe { &*context.cast::<Telling>() });
}

/// Deliver the exit of `process` to `tx`, shaped by `f`, exactly once.
/// `group` identifies the group led by `process`, if any. By then nothing that
/// the program left is running, and nothing is held for it any more.
pub(crate) fn watch<E: Send + 'static>(
    process: OwnedHandle,
    group: Option<GroupHandle>,
    confined: Option<ConfinedJob>,
    tx: Sender<E>,
    f: impl FnOnce(WaitOutcome) -> E + Send + 'static,
) -> Watch {
    let handle = Arc::new(process);
    let process = Arc::clone(&handle);
    let telling: Arc<Telling> = Arc::new(Mutex::new(Some(Box::new(move || {
        let mut code: u32 = 0;
        // SAFETY: `process` is open, and `code` is a local.
        unsafe { GetExitCodeProcess(raw(&process), &raw mut code) };
        let status = std::os::windows::process::ExitStatusExt::from_raw(code);
        drop(confined);
        let _ = tx.send(f(WaitOutcome::from_exit_status(status)));
    }))));
    let mut wait_handle: HANDLE = std::ptr::null_mut();
    // SAFETY: `handle` and `telling` live in the `Watch`, whose drop ends the wait.
    let ok = unsafe {
        RegisterWaitForSingleObject(
            &raw mut wait_handle,
            raw(&handle),
            Some(wait_callback),
            Arc::as_ptr(&telling).cast(),
            INFINITE,
            // The callback may wait for what the program left to end.
            WT_EXECUTEONLYONCE | WT_EXECUTELONGFUNCTION,
        )
    };
    assert!(
        ok != 0,
        "RegisterWaitForSingleObject for a watched process must not fail"
    );
    Watch {
        handle,
        wait_handle,
        telling,
        group,
    }
}

/// A subscription on one watched process. Dropping it blocks for the child's
/// exit and unregisters the callback, same as [`Self::reap`] with its
/// outcome discarded.
#[must_use]
pub(crate) struct Watch {
    /// Needs `SYNCHRONIZE`, `PROCESS_QUERY_LIMITED_INFORMATION` and
    /// `PROCESS_TERMINATE`: a handle from creation has them all.
    handle: Arc<OwnedHandle>,
    wait_handle: HANDLE,
    telling: Arc<Telling>,
    /// Held past the wait in `drop`, so this handle never closes the Job
    /// before its leader has exited.
    group: Option<GroupHandle>,
}

// SAFETY: the wait's `HANDLE` is an opaque kernel object reference; Windows
// itself requires no thread affinity to use one.
unsafe impl Send for Watch {}
unsafe impl Sync for Watch {}

impl Watch {
    /// Terminate the process with ral's kill exit code.
    pub(crate) fn kill(&self) {
        unsafe { TerminateProcess(raw(&self.handle), KILL_EXIT_CODE as u32) };
    }

    /// The group this child leads, if any.
    pub(crate) fn group(&self) -> Option<GroupHandle> {
        self.group.clone()
    }

    /// Block for the child's exit, unregister the callback, and discard the
    /// exit code: every subscriber has already received it through `watch`'s
    /// `f`.
    ///
    /// # Errors
    /// Returns `Err` if the wait fails.
    pub(crate) fn reap(self) -> io::Result<()> {
        block_until_exit(raw(&self.handle))
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle() as HANDLE
}

/// A process handle that has signalled stays signalled, so this is safe to
/// call whether or not the child has already exited.
fn block_until_exit(handle: HANDLE) -> io::Result<()> {
    let ret = unsafe { WaitForSingleObject(handle, INFINITE) };
    if ret == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = block_until_exit(raw(&self.handle));
        // SAFETY: the wait is this watch's own. `INVALID_HANDLE_VALUE` waits for a
        // callback under way; one not yet begun is cancelled.
        unsafe { UnregisterWaitEx(self.wait_handle, INVALID_HANDLE_VALUE) };
        tell(&self.telling);
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use crate::process::ChildHandle;
    use crate::process::outcome::WaitOutcome;

    /// Also where the drop comes before Windows has called.
    #[test]
    fn a_dropped_watch_still_tells_the_exit() {
        for _ in 0..50 {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "exit 3"]);
            let child = crate::process::spawn(&mut command).expect("spawn cmd");
            let (tx, rx) = channel();
            drop(ChildHandle::from_std(child).into_watch(tx, std::convert::identity));
            assert_eq!(rx.try_recv(), Ok(WaitOutcome::Exited(3)));
        }
    }

    /// The watch waits on the child's own handle, with no reopen by pid.
    #[test]
    fn a_watched_childs_own_handle_delivers_its_exit() {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "exit 3"]);
        let child = crate::process::spawn(&mut command).expect("spawn cmd");
        let (tx, rx) = channel();
        let watch = ChildHandle::from_std(child).into_watch(tx, std::convert::identity);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10))
                .expect("exit within timeout"),
            WaitOutcome::Exited(3)
        );
        watch.reap().expect("reap");
    }
}
