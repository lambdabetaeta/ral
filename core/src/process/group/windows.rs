//! Windows process groups — counterpart to the `unix` sibling.
//!
//! With no pgid and no `kill(-pgid, …)`, a group here is a Job Object and its
//! member list, held by a [`JobGroup`] that every [`GroupHandle`] shares.
//! Stages spawn `CREATE_NEW_PROCESS_GROUP`, addressable one at a time by
//! `GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid)` (such a group suppresses
//! Ctrl-C but always takes Ctrl-Break), and go into the job, so one
//! `TerminateJobObject` reaches descendants too.  A console group cannot be
//! joined after spawn: hence a fan-out over the members, not one call.

use std::io;
use std::os::windows::io::{
    AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
    JobObjectAssociateCompletionPortInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemServices::JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess};

use super::{GroupHandle, Pgid, Step};
use crate::fact::{PrepareCause, PrepareFailure, PrepareStep, PrepareSubject};
use crate::process::outcome::KILL_EXIT_CODE;
use crate::sync::LockExt as _;

/// One group's Job Object, owned. Dropping it closes the job's last handle,
/// and `KILL_ON_JOB_CLOSE` kills every member still alive.
pub(crate) struct JobGroup {
    job: OwnedHandle,
    /// Posts `ACTIVE_PROCESS_ZERO` once the whole job, not merely the
    /// leader, has drained.
    port: OwnedHandle,
    leader: Pgid,
    /// Outlives the spawner's child, so the exit code stays readable. `None`
    /// when duplicating it failed: the group's ending is then `Unknown`.
    leader_process: Option<OwnedHandle>,
    /// Joined members. A held handle keeps its pid from naming another
    /// process, so Ctrl-Break by pid reaches only members.
    members: Mutex<Vec<(u32, OwnedHandle)>>,
    /// Latched on `ACTIVE_PROCESS_ZERO`.
    drained: AtomicBool,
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

    /// Every member dies at once with ral's kill exit code, there being no
    /// signal number to pass through. Idempotent.
    pub(crate) fn kill(&self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), KILL_EXIT_CODE.cast_unsigned());
        }
    }

    /// Non-blocking: the leader's exit code once every member has exited.
    pub(crate) fn try_reap(&self) -> ReapStatus {
        if !self.drain_port() {
            return ReapStatus::Running;
        }
        let Some(leader) = &self.leader_process else {
            return ReapStatus::Unknown;
        };
        let mut code: u32 = 0;
        if unsafe { GetExitCodeProcess(leader.as_raw_handle(), &raw mut code) } == 0 {
            return ReapStatus::Unknown;
        }
        // The leader is gone, so 259 (`STILL_ACTIVE`) is a genuine exit code.
        ReapStatus::Exited(code.cast_signed())
    }

    pub(crate) const fn label(&self) -> Pgid {
        self.leader
    }

    /// Pump the port without waiting; `true` once `ACTIVE_PROCESS_ZERO` has
    /// been seen.
    fn drain_port(&self) -> bool {
        while !self.drained.load(Ordering::Acquire) {
            let mut message: u32 = 0;
            let mut key: usize = 0;
            let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
            let dequeued = unsafe {
                GetQueuedCompletionStatus(
                    self.port.as_raw_handle(),
                    &raw mut message,
                    &raw mut key,
                    &raw mut overlapped,
                    0,
                )
            };
            if dequeued == 0 {
                return false;
            }
            if message == JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO {
                self.drained.store(true, Ordering::Release);
            }
        }
        true
    }
}

/// Reap-poll outcome for a group.
pub enum ReapStatus {
    /// Every member has exited, but the leader's exit code is unreadable.
    Unknown,
    /// At least one member is still alive.
    Running,
    /// Every member has exited; the payload is the *leader's* exit code.
    Exited(i32),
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
        subject: PrepareSubject::Child,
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
            drained: AtomicBool::new(false),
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

/// Cap the active-process count of `job`, before the child it holds runs: the
/// child's group's job, or one made for it alone.  Windows puts a child in no
/// second job unless nested, which ral never arranges.
///
/// Read-modify-write, because one `LimitFlags` word carries every limit the
/// job has: assigning it would strip `KILL_ON_JOB_CLOSE`.  Under a lock of
/// its own, as joiners cap their group's job concurrently.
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
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    let queried = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw mut info).cast(),
            cb::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(),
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

    /// A grant's process cap lands on a job already armed by
    /// [`install_kill_on_close`], and a dropped [`JobGroup`] kills surviving
    /// members by closing the last handle to it — so the cap must leave that
    /// arm alone.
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
