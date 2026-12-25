//! Windows process groups use a Job Object for termination. Each stage starts
//! its own console group: membership cannot be changed after spawn. Ctrl-C
//! is disabled for new groups; send Ctrl-Break to each registered group.

use std::io;
use std::os::windows::io::{
    AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
    JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, INFINITE};

use super::{GroupHandle, Pgid, Step};
use crate::fact::{PrepareCause, PrepareFailure, PrepareStep};
use crate::process::outcome::KILL_EXIT_CODE;
use crate::sync::LockExt as _;

/// Owned Job handle. `KILL_ON_JOB_CLOSE` terminates members on last close.
pub(crate) struct JobGroup {
    job: OwnedHandle,
    /// Hears of each member's birth and exit.
    port: OwnedHandle,
    leader: Pgid,
    /// Keeps the leader's pid from naming another process, so Ctrl-Break
    /// reaches only it. `None` when duplicating it failed: it is then sent none.
    leader_process: Option<OwnedHandle>,
    /// Joined members. A held handle keeps its pid from naming another
    /// process, so Ctrl-Break by pid reaches only members.
    members: Mutex<Vec<(u32, OwnedHandle)>>,
}

impl JobGroup {
    /// `CTRL_BREAK_EVENT` to the leader and every member whose pid is held.
    pub(crate) fn interrupt(&self) {
        let members = self.members.lock_ignore_poison();
        let leader = self
            .leader_process
            .as_ref()
            .map(|_| self.leader.as_raw().cast_unsigned());
        for pid in leader
            .into_iter()
            .chain(members.iter().map(|&(pid, _)| pid))
        {
            unsafe {
                GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
            }
        }
    }

    /// Terminate the Job with ral's kill exit code. Idempotent.
    pub(crate) fn kill(&self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), KILL_EXIT_CODE.cast_unsigned());
        }
    }

    pub(crate) const fn label(&self) -> Pgid {
        self.leader
    }

    /// Whether every member, descendants included, has exited, waiting at most
    /// `wait`. The job's own count decides: Windows does not promise every post
    /// to the port, and posts there the end of any job nested in this one.
    pub(crate) fn drained_within(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while !self.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            self.wait_for_post(left);
        }
        true
    }

    fn is_empty(&self) -> bool {
        // SAFETY: the class's own struct, all integers.
        let accounts: io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> = unsafe {
            information(
                self.job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
            )
        };
        accounts.is_ok_and(|accounts| accounts.ActiveProcesses == 0)
    }

    /// Take the port's next post, whatever it says.
    fn wait_for_post(&self, wait: Duration) {
        let mut message: u32 = 0;
        let mut key: usize = 0;
        let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
        // SAFETY: `self` keeps the port open; the rest are outputs.
        unsafe {
            GetQueuedCompletionStatus(
                self.port.as_raw_handle(),
                &raw mut message,
                &raw mut key,
                &raw mut overlapped,
                millis_up(wait),
            );
        }
    }
}

/// `wait` in whole milliseconds, rounded up so that a short one is no spin;
/// a long one is cut below `INFINITE`.
fn millis_up(wait: Duration) -> u32 {
    let millis = wait.as_nanos().div_ceil(1_000_000);
    u32::try_from(millis).unwrap_or(INFINITE).min(INFINITE - 1)
}

/// A launch's group, prepared before its child exists.
pub(in crate::process) enum PreparedGroup {
    None,
    NewLeader {
        job: OwnedHandle,
        port: OwnedHandle,
    },
    /// The group joined, which keeps its Job open until registration.
    Join(GroupHandle),
}

pub(in crate::process) fn prepare_group(step: &Step) -> Result<PreparedGroup, PrepareFailure> {
    let failure = |step, error: io::Error| PrepareFailure {
        step,
        cause: PrepareCause::Io(Box::new(crate::io::failure(&error))),
    };
    match step {
        Step::Inherit => Ok(PreparedGroup::None),
        Step::NewLeader | Step::NewSession => {
            let job = create_job().map_err(|e| failure(PrepareStep::Job, e))?;
            install_kill_on_close(job.as_handle())
                .map_err(|e| failure(PrepareStep::JobKillOnClose, e))?;
            let port =
                completion_port(job.as_handle()).map_err(|e| failure(PrepareStep::Job, e))?;
            Ok(PreparedGroup::NewLeader { job, port })
        }
        Step::Join(group) => Ok(PreparedGroup::Join(group.clone())),
    }
}

/// The job a prepared child is assigned to.
pub(in crate::process) fn prepared_job(prepared: &PreparedGroup) -> Option<HANDLE> {
    match prepared {
        PreparedGroup::None => None,
        PreparedGroup::NewLeader { job, .. } => Some(job.as_raw_handle()),
        PreparedGroup::Join(group) => Some(group.as_job().job.as_raw_handle()),
    }
}

/// Register child `pid`, already assigned to its prepared Job: `launch`'s
/// Windows arm spawns suspended, assigns, then resumes, so no user code has
/// run yet. `Some` for a new leader.
pub(in crate::process) fn register_prepared_group(
    prepared: PreparedGroup,
    pid: u32,
    process: HANDLE,
) -> Option<GroupHandle> {
    match prepared {
        PreparedGroup::None => None,
        PreparedGroup::NewLeader { job, port } => Some(GroupHandle::job(Arc::new(JobGroup {
            job,
            port,
            leader: Pgid::of_child(pid),
            leader_process: duplicate(process),
            members: Mutex::new(Vec::new()),
        }))),
        PreparedGroup::Join(group) => {
            if let Some(member) = duplicate(process) {
                group
                    .as_job()
                    .members
                    .lock_ignore_poison()
                    .push((pid, member));
            }
            None
        }
    }
}

/// Cap the Job's active-process count before resuming the child. Keep the
/// read-modify-write locked across concurrent joiners to preserve all existing
/// `LimitFlags`, including `KILL_ON_JOB_CLOSE`.
pub(crate) fn set_active_process_limit(job: HANDLE, limit: u32) -> io::Result<()> {
    static LIMIT_WORD: Mutex<()> = Mutex::new(());
    let _word = LIMIT_WORD.lock_ignore_poison();
    let mut info = extended_limits(job)?;
    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    info.BasicLimitInformation.ActiveProcessLimit = limit;
    set_information(job, JobObjectExtendedLimitInformation, &info)
}

fn create_job() -> io::Result<OwnedHandle> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh, non-null handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(job) })
}

/// Set on a fresh job, which nothing else can yet write.
fn install_kill_on_close(job: BorrowedHandle<'_>) -> io::Result<()> {
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    set_information(
        job.as_raw_handle(),
        JobObjectExtendedLimitInformation,
        &info,
    )
}

fn completion_port(job: BorrowedHandle<'_>) -> io::Result<OwnedHandle> {
    let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
    if port.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh, non-null handle that nothing else owns.
    let port = unsafe { OwnedHandle::from_raw_handle(port) };
    let mut assoc: JOBOBJECT_ASSOCIATE_COMPLETION_PORT = unsafe { std::mem::zeroed() };
    assoc.CompletionKey = job.as_raw_handle();
    assoc.CompletionPort = port.as_raw_handle();
    set_information(
        job.as_raw_handle(),
        JobObjectAssociateCompletionPortInformation,
        &assoc,
    )?;
    Ok(port)
}

fn extended_limits(job: HANDLE) -> io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
    // SAFETY: the class's own struct, all integers.
    unsafe { information(job, JobObjectExtendedLimitInformation) }
}

/// `QueryInformationJobObject`.
///
/// # Safety
/// `T` is the struct of the information `class`, and valid for any bytes.
unsafe fn information<T>(job: HANDLE, class: JOBOBJECTINFOCLASS) -> io::Result<T> {
    let mut info: T = unsafe { std::mem::zeroed() };
    let queried = unsafe {
        QueryInformationJobObject(
            job,
            class,
            (&raw mut info).cast(),
            cb::<T>(),
            std::ptr::null_mut(),
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// `SetInformationJobObject` for an information class whose struct is `T`.
fn set_information<T>(job: HANDLE, class: JOBOBJECTINFOCLASS, info: &T) -> io::Result<()> {
    let set =
        unsafe { SetInformationJobObject(job, class, std::ptr::from_ref(info).cast(), cb::<T>()) };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `size_of::<T>()` as the `u32` a job-information length argument wants.
#[allow(
    clippy::cast_possible_truncation,
    reason = "called only for Win32 information-class structs: fixed layouts of a few dozen bytes"
)]
const fn cb<T>() -> u32 {
    std::mem::size_of::<T>() as u32
}

/// A process handle of our own, which outlives the spawner's; `None` on
/// failure, tolerated as no handle.
fn duplicate(process: HANDLE) -> Option<OwnedHandle> {
    let mut dup: HANDLE = std::ptr::null_mut();
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            process,
            GetCurrentProcess(),
            &raw mut dup,
            0,
            FALSE,
            DUPLICATE_SAME_ACCESS,
        )
    };
    // SAFETY: on success `dup` is a fresh handle that nothing else owns.
    (duplicated != 0).then(|| unsafe { OwnedHandle::from_raw_handle(dup) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Setting the process limit preserves `KILL_ON_JOB_CLOSE`.
    #[test]
    fn process_cap_preserves_kill_on_close() {
        let job = create_job().unwrap();
        install_kill_on_close(job.as_handle()).unwrap();
        set_active_process_limit(job.as_raw_handle(), 7).unwrap();

        let info = extended_limits(job.as_raw_handle()).unwrap();
        let flags = info.BasicLimitInformation.LimitFlags;
        assert_ne!(flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0);
        assert_ne!(flags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0);
        assert_eq!(info.BasicLimitInformation.ActiveProcessLimit, 7);
    }
}
