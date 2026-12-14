//! Windows reaper: `RegisterWaitForSingleObject` per watched handle, no
//! polling thread and no stops — job control has no Windows counterpart.
//!
//! `watch` takes the child's own process handle and registers a one-shot wait
//! whose callback posts the exit. `reap`, and `Drop`, block on the same handle
//! themselves before unregistering: a process handle that has signalled
//! stays signalled, so by the time either calls `UnregisterWaitEx` the
//! thread-pool callback has already fired (or is finishing) and freed its
//! context — never cancelled unfired, which would leak it.

use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::sync::Mutex;
use std::sync::mpsc::Sender;

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, RegisterWaitForSingleObject, TerminateProcess, UnregisterWaitEx,
    WT_EXECUTEONLYONCE, WaitForSingleObject,
};

use crate::process::GroupHandle;
use crate::process::outcome::{KILL_EXIT_CODE, WaitOutcome};
use crate::sync::LockExt as _;

struct CallbackCtx<E: Send + 'static> {
    /// Borrowed from `Watch::handle`, which outlives the callback: `Drop`
    /// waits the callback out before its fields drop.
    handle: HANDLE,
    tx: Sender<E>,
    f: Box<dyn FnOnce(WaitOutcome) -> E + Send>,
}

/// The callback `RegisterWaitForSingleObject` invokes on a thread-pool
/// thread once the handle signals. Windows has no stop to report, so the
/// only event is the terminal one.
unsafe extern "system" fn wait_callback<E: Send + 'static>(
    context: *mut core::ffi::c_void,
    _timed_out: bool,
) {
    let ctx = unsafe { Box::from_raw(context.cast::<CallbackCtx<E>>()) };
    let mut code: u32 = 0;
    unsafe { GetExitCodeProcess(ctx.handle, &raw mut code) };
    let outcome =
        WaitOutcome::from_exit_status(std::os::windows::process::ExitStatusExt::from_raw(code));
    let _ = ctx.tx.send((ctx.f)(outcome));
}

/// Deliver the exit of `process` to `tx`, shaped by `f`, exactly once.
/// `group` is the one `process` leads, if any.
pub(crate) fn watch<E: Send + 'static>(
    process: OwnedHandle,
    group: Option<GroupHandle>,
    tx: Sender<E>,
    f: impl FnOnce(WaitOutcome) -> E + Send + 'static,
) -> Watch {
    let handle = raw(&process);
    let ctx = Box::into_raw(Box::new(CallbackCtx {
        handle,
        tx,
        f: Box::new(f),
    }));
    let mut wait_handle: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        RegisterWaitForSingleObject(
            &raw mut wait_handle,
            handle,
            Some(wait_callback::<E>),
            ctx.cast(),
            INFINITE,
            WT_EXECUTEONLYONCE,
        )
    };
    if ok == 0 {
        // The callback will never run to reclaim `ctx`; reclaim it here.
        drop(unsafe { Box::from_raw(ctx) });
        panic!("RegisterWaitForSingleObject for a watched process must not fail");
    }

    Watch {
        handle: process,
        wait_handle: Mutex::new(Some(wait_handle)),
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
    handle: OwnedHandle,
    wait_handle: Mutex<Option<HANDLE>>,
    /// Held past the wait in `drop`, so this handle never closes the Job
    /// before its leader has exited.
    group: Option<GroupHandle>,
}

// SAFETY: the wait's `HANDLE` is an opaque kernel object reference; Windows
// itself requires no thread affinity to use one.
unsafe impl Send for Watch {}
unsafe impl Sync for Watch {}

impl Watch {
    /// No job control exists here, so the only sanctioned act is
    /// termination, with ral's own kill exit code — Unix has signals,
    /// Windows has this.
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
        // `self` drops here: unregistering is then a formality, the
        // callback having already fired on the same signalled handle.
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
        // Taken before the `if let` rather than in its scrutinee: a guard
        // there would hold the lock across the whole body, including the
        // `UnregisterWaitEx` that waits a callback out.
        let wait_handle = self.wait_handle.lock_ignore_poison().take();
        if let Some(wh) = wait_handle {
            // `INVALID_HANDLE_VALUE` is the sentinel that makes this call
            // block until any in-flight callback finishes, rather than
            // taking a completion-event HANDLE. The wait having already
            // been satisfied above, this only waits one out — never cancels
            // one unfired, which would leak its `ctx`.
            unsafe { UnregisterWaitEx(wh, INVALID_HANDLE_VALUE) };
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use crate::process::ChildHandle;
    use crate::process::outcome::WaitOutcome;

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
