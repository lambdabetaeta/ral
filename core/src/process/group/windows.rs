//! Windows process groups use a Job Object for termination. Each stage starts
//! its own console group: membership cannot be changed after spawn. Ctrl-C
//! is disabled for new groups; send Ctrl-Break to each registered group.

use std::io;
use std::mem::{ManuallyDrop, offset_of};
use std::os::windows::io::{
    AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, FALSE,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
    JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use super::{GroupHandle, Pgid, Step};
use crate::fact::{
    BudgetFailure, BudgetSetFailure, LaunchFailure, PrepareCause, PrepareFailure, PrepareStep,
};
use crate::process::launch::{PathSandbox, refused};
use crate::process::outcome::KILL_EXIT_CODE;
use crate::process::{POLL_SLICE, Unstarted};
use crate::sync::LockExt as _;

/// An owned Job, whose members end with its last handle.
pub(in crate::process) struct Job {
    handle: OwnedHandle,
    /// Hears of each member's birth and exit.
    port: OwnedHandle,
}

/// The Job that a leader and those who join it are in.
pub(crate) struct JobGroup {
    job: Job,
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

    pub(crate) fn kill(&self) {
        let _ = self.job.kill();
    }

    pub(crate) fn drained_within(&self, wait: Duration) -> bool {
        self.job.drained_within(wait)
    }

    pub(crate) const fn label(&self) -> Pgid {
        self.leader
    }
}

impl Job {
    fn new() -> Result<Self, PrepareFailure> {
        let failure = |step| {
            move |error: io::Error| PrepareFailure {
                step,
                cause: PrepareCause::Io(Box::new(crate::io::failure(&error))),
            }
        };
        let handle = create_job().map_err(failure(PrepareStep::Job))?;
        install_kill_on_close(handle.as_handle()).map_err(failure(PrepareStep::JobKillOnClose))?;
        let port = completion_port(handle.as_handle()).map_err(failure(PrepareStep::Job))?;
        Ok(Self { handle, port })
    }

    pub(in crate::process) fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    /// End each member by its own handle, given back to wait on, until none is
    /// new; one born later stays counted. `TerminateJobObject` counts members
    /// out, here and in nested jobs, before they have ended, so it is left for a
    /// job whose members cannot all be opened.
    fn kill(&self) -> io::Result<Vec<OwnedHandle>> {
        let code = KILL_EXIT_CODE.cast_unsigned();
        // A held handle keeps its pid from naming another process.
        let mut killed: Vec<(u32, OwnedHandle)> = Vec::new();
        loop {
            let born = self.members(|pid| killed.iter().all(|&(known, _)| known != pid));
            let born = born.inspect_err(|_| unsafe {
                TerminateJobObject(self.raw(), code);
            })?;
            if born.is_empty() {
                return Ok(killed.into_iter().map(|(_, member)| member).collect());
            }
            for (_, member) in &born {
                unsafe { TerminateProcess(member.as_raw_handle(), code) };
            }
            killed.extend(born);
        }
    }

    /// End every member, and whether all are seen to have ended within `wait`. A
    /// member's own handle says that it has, with all that it held closed; the
    /// count says that there is no other. None is born after that, for only a
    /// member bears one.
    fn end_within(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while !self.is_empty() {
            if Instant::now() >= deadline {
                return false;
            }
            let Ok(members) = self.kill() else {
                return false;
            };
            if !members.iter().all(|member| ends_by(member, deadline)) {
                return false;
            }
        }
        true
    }

    /// The members now whose pid is `wanted`, those of the jobs nested in this
    /// one included.
    fn members(&self, wanted: impl Fn(u32) -> bool) -> io::Result<Vec<(u32, OwnedHandle)>> {
        let pids = self.pids()?.into_iter().filter(|&pid| wanted(pid));
        pids.filter_map(|pid| {
            let member = self.member(pid).transpose()?;
            Some(member.map(|member| (pid, member)))
        })
        .collect()
    }

    /// The member `pid`; `None` if it has ended, its pid free or another's by now.
    fn member(&self, pid: u32) -> io::Result<Option<OwnedHandle>> {
        let rights = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let process = unsafe { OpenProcess(rights, FALSE, pid) };
        if process.is_null() {
            let error = io::Error::last_os_error();
            let ended = error.raw_os_error() == Some(ERROR_INVALID_PARAMETER.cast_signed())
                || !self.pids()?.contains(&pid);
            return if ended { Ok(None) } else { Err(error) };
        }
        // SAFETY: a fresh, non-null handle that nothing else owns.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        let mut inside = FALSE;
        if unsafe { IsProcessInJob(process.as_raw_handle(), self.raw(), &raw mut inside) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((inside != FALSE).then_some(process))
    }

    fn pids(&self) -> io::Result<Vec<u32>> {
        const PIDS: usize =
            offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
        // In words, as the pids are.
        let mut list = vec![0usize; 64];
        loop {
            let size = u32::try_from(size_of_val(&*list)).expect("a job's pids are under 4 GiB");
            // SAFETY: `list` is `size` bytes long.
            let queried = unsafe {
                QueryInformationJobObject(
                    self.raw(),
                    JobObjectBasicProcessIdList,
                    list.as_mut_ptr().cast(),
                    size,
                    std::ptr::null_mut(),
                )
            };
            if queried != 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_MORE_DATA.cast_signed()) {
                return Err(error);
            }
            list = vec![0; 2 * list.len()];
        }
        // SAFETY: `list` is longer than the struct, aligned for it, and valid for any bytes.
        let head = unsafe { &*list.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
        let listed = head.NumberOfProcessIdsInList as usize;
        let pids = list[PIDS..].iter().take(listed);
        Ok(pids
            .map(|&pid| u32::try_from(pid).expect("a pid is a u32"))
            .collect())
    }

    /// Whether every member, descendants included, has exited, waiting at most
    /// `wait`. The job's own count decides: Windows does not promise every post
    /// to the port, and posts there the end of any job nested in this one.
    fn drained_within(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while !self.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            self.wait_for_post(left.min(POLL_SLICE));
        }
        true
    }

    fn is_empty(&self) -> bool {
        // SAFETY: the class's own struct, all integers.
        let accounts: io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> =
            unsafe { information(self.raw(), JobObjectBasicAccountingInformation) };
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

/// A confined program's own Job, with its sandbox. Dropping it ends whatever the
/// program left running, and lets go of the sandbox only after that.
pub(crate) struct ConfinedJob {
    job: Job,
    /// Dropped by hand, for it must not be where the Job is not empty.
    sandbox: ManuallyDrop<PathSandbox>,
}

impl ConfinedJob {
    pub(in crate::process) fn new(sandbox: PathSandbox) -> Result<Self, PrepareFailure> {
        Ok(Self {
            job: Job::new()?,
            sandbox: ManuallyDrop::new(sandbox),
        })
    }

    pub(in crate::process) const fn job(&self) -> &Job {
        &self.job
    }

    pub(in crate::process) fn environment(&self) -> &HANDLE {
        self.sandbox.environment()
    }
}

impl Drop for ConfinedJob {
    fn drop(&mut self) {
        const GRACE: Duration = Duration::from_secs(5);
        if self.job.end_within(GRACE) {
            // SAFETY: dropped here alone, and never used again.
            unsafe { ManuallyDrop::drop(&mut self.sandbox) };
        } else {
            crate::io::terminal::shell_warning(
                "Something that a confined program left running may not have ended, so the places of its grant cannot be moved until ral ends",
            );
        }
    }
}

/// Whether `process` has ended by `deadline`.
fn ends_by(process: &OwnedHandle, deadline: Instant) -> bool {
    let left = deadline.saturating_duration_since(Instant::now());
    unsafe { WaitForSingleObject(process.as_raw_handle(), millis_up(left)) == WAIT_OBJECT_0 }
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
    NewLeader(Job),
    /// The group joined, which keeps its Job open until registration.
    Join(GroupHandle),
}

pub(in crate::process) fn prepare_group(step: &Step) -> Result<PreparedGroup, PrepareFailure> {
    match step {
        Step::Inherit => Ok(PreparedGroup::None),
        Step::NewLeader | Step::NewSession => Job::new().map(PreparedGroup::NewLeader),
        Step::Join(group) => Ok(PreparedGroup::Join(group.clone())),
    }
}

/// The job a prepared child is assigned to.
pub(in crate::process) fn prepared_job(prepared: &PreparedGroup) -> Option<HANDLE> {
    match prepared {
        PreparedGroup::None => None,
        PreparedGroup::NewLeader(job) => Some(job.raw()),
        PreparedGroup::Join(group) => Some(group.as_job().job.raw()),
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
        PreparedGroup::NewLeader(job) => Some(GroupHandle::job(Arc::new(JobGroup {
            job,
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

/// A Job that caps how many processes a program runs at once. It outlives its
/// handle, and goes with its last member.
pub(in crate::process) fn budget_job() -> Result<OwnedHandle, Unstarted> {
    let limit = crate::process::limits::ACTIVE_PROCESS_CAP;
    let failure = |cause| {
        let limit = u64::from(limit).into();
        refused(LaunchFailure::Budget(BudgetFailure::SetBudget {
            limit,
            cause,
        }))
    };
    let job = create_job().map_err(|e| failure(BudgetSetFailure::CreateJob((&e).into())))?;
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    info.BasicLimitInformation.ActiveProcessLimit = limit;
    set_information(
        job.as_raw_handle(),
        JobObjectExtendedLimitInformation,
        &info,
    )
    .map_err(|e| failure(BudgetSetFailure::SetJobLimit((&e).into())))?;
    Ok(job)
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
    use std::time::{Duration, Instant};

    use super::ends_by;
    use crate::process::{Launch, POLL_SLICE, Placement, SessionScope, StdioSpec};

    /// Far longer than a killed process takes to end, and far shorter than a ping here.
    const LONG: Duration = Duration::from_secs(20);

    /// Also where a member bears others all the while.
    #[test]
    fn a_job_says_that_all_have_ended_only_once_they_have() {
        crate::isolated!(a_job_says_that_all_have_ended_only_once_they_have, || {
            let mut launch = Launch::new(r"C:\Windows\System32\cmd.exe");
            let bear = "for /l %i in (0,0,1) do @start /b ping -n 60 127.0.0.1";
            launch.args(["/d", "/c", bear]);
            launch.stdin(StdioSpec::Null).stdout(StdioSpec::Null);
            let spawned = launch.spawn(Placement::NewSession, &SessionScope::default().child());
            let Ok(spawned) = spawned else {
                panic!("cmd.exe starts");
            };
            let group = spawned.child.group().expect("a leader has its job");
            let job = &group.as_job().job;
            while job.pids().unwrap().len() < 4 {
                std::thread::sleep(POLL_SLICE);
            }
            let members = job.members(|_| true).unwrap();
            assert!(job.end_within(LONG), "a member is left");
            assert!((members.iter()).all(|(_, member)| ends_by(member, Instant::now())));
            assert_eq!(job.pids().unwrap().len(), 0);
        });
    }
}
