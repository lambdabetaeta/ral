//! Windows launch with explicit handle inheritance and Job Object assignment
//! before resuming the child.

use super::{StdioSpec, UnplacedChild, Unstarted, prepare_io, refused, windows_args};
use crate::error::Error;
use crate::fact::{
    BudgetFailure, BudgetSetFailure, LaunchFailure, OsFailure, PrepareCause, PrepareFailure,
    PrepareInvalid, PrepareStep, StandardStream,
};
use crate::process::group::Step;
use crate::process::outcome::KILL_EXIT_CODE;
use crate::process::{ChildHandle, GroupHandle};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_CAPABILITIES;
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
};

/// The `AppContainer` identity a child is created under, as
/// `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` takes it. Every pointer in
/// the value points into `self`, so it is valid while `self` lives.
pub(crate) trait ContainerToken: Send {
    fn capabilities(&self) -> SECURITY_CAPABILITIES;
}

/// What holds a child to a policy from before it runs.
#[cfg(test)]
pub(crate) trait Confinement: Send {
    /// What `CreateProcessSecurityEnvironment` made.
    fn environment(&self) -> &HANDLE;
}

/// `ProcThreadAttributeSecurityEnvironment` (35), an input: a pointer to the
/// environment's handle.
#[cfg(test)]
const PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT: u32 = 0x23 | 0x0002_0000;

pub(crate) struct Launch {
    program: OsString,
    arg0: Option<OsString>,
    args: Vec<OsString>,
    env: std::collections::BTreeMap<EnvKey, EnvEdit>,
    cwd: Option<PathBuf>,
    stdin: StdioSpec,
    stdout: StdioSpec,
    stderr: StdioSpec,
    stderr_to_stdout: bool,
    /// A handle a test keeps inheritable, to observe the flag restored.
    #[cfg(test)]
    admitted: Vec<std::os::windows::io::RawHandle>,
    /// The `AppContainer` identity the child is created under, if any.
    token: Option<Box<dyn ContainerToken>>,
    #[cfg(test)]
    confinement: Option<Box<dyn Confinement>>,
    /// A grant's process budget, set on the child's Job Object while it is
    /// still suspended.
    pub(in crate::process) process_cap: bool,
}

#[derive(Eq)]
struct EnvKey {
    folded: Vec<u8>,
    original: OsString,
}

impl PartialEq for EnvKey {
    fn eq(&self, other: &Self) -> bool {
        self.folded == other.folded
    }
}

impl PartialOrd for EnvKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EnvKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.folded.cmp(&other.folded)
    }
}

enum EnvEdit {
    Set(OsString),
    Remove,
}

impl Launch {
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        Self {
            program: program.as_ref().to_os_string(),
            arg0: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: None,
            stdin: StdioSpec::Inherit,
            stdout: StdioSpec::Inherit,
            stderr: StdioSpec::Inherit,
            stderr_to_stdout: false,
            #[cfg(test)]
            admitted: Vec::new(),
            token: None,
            #[cfg(test)]
            confinement: None,
            process_cap: false,
        }
    }

    pub(crate) fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    /// The command line's first token, which need not name the image.
    pub(crate) fn arg0(&mut self, arg0: impl AsRef<OsStr>) -> &mut Self {
        self.arg0 = Some(arg0.as_ref().to_os_string());
        self
    }

    pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|arg| arg.as_ref().to_os_string()));
        self
    }

    pub(super) fn env(&mut self, key: impl AsRef<OsStr>, val: impl AsRef<OsStr>) -> &mut Self {
        self.env.insert(
            env_key(key.as_ref()),
            EnvEdit::Set(val.as_ref().to_os_string()),
        );
        self
    }

    pub(super) fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Self {
        self.env.insert(env_key(key.as_ref()), EnvEdit::Remove);
        self
    }

    pub(super) fn current_dir(&mut self, dir: &Path) -> &mut Self {
        self.cwd = Some(dir.to_path_buf());
        self
    }

    pub fn stdin(&mut self, stdio: StdioSpec) -> &mut Self {
        self.stdin = stdio;
        self
    }

    pub fn stdout(&mut self, stdio: StdioSpec) -> &mut Self {
        self.stdout = stdio;
        self
    }

    pub fn stderr(&mut self, stdio: StdioSpec) -> &mut Self {
        self.stderr = stdio;
        self
    }

    /// Alias the final stdout handle when lowering standard streams.
    pub(crate) fn dup_stdout_to_stderr(&mut self) {
        self.stderr_to_stdout = true;
    }

    /// Create the child under `token`'s `AppContainer` identity.
    pub(crate) fn contain(&mut self, token: Box<dyn ContainerToken>) -> &mut Self {
        self.token = Some(token);
        self
    }

    /// Create the child under `confinement`, which lives as long as its handle.
    #[cfg(test)]
    pub(crate) fn confine(&mut self, confinement: Box<dyn Confinement>) -> &mut Self {
        self.confinement = Some(confinement);
        self
    }

    /// Create the child under `step`.
    pub(super) fn create(
        self,
        step: &crate::process::group::Step,
        scope: &crate::process::Scope,
    ) -> super::Created<impl FnOnce(&mut UnplacedChild<'_>) -> Result<(), Unstarted>> {
        scope.poll()?;
        let child = spawn(self, step)?;
        Ok((child, None, |_: &mut UnplacedChild<'_>| Ok(())))
    }
}

fn env_key(key: &OsStr) -> EnvKey {
    EnvKey {
        folded: key.as_encoded_bytes().to_ascii_uppercase(),
        original: key.to_os_string(),
    }
}

/// Byte count for `STARTUPINFOEXW.cb`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a fixed Win32 layout; size_of is a compile-time constant of ~112, nowhere near u32::MAX"
)]
const STARTUPINFOEXW_CB: u32 = std::mem::size_of::<STARTUPINFOEXW>() as u32;

fn spawn(launch: Launch, step: &Step) -> Result<ChildHandle, Unstarted> {
    reject_batch(&launch.program)?;
    let prepared = crate::process::group::prepare_group(step)
        .map_err(|e| refused(LaunchFailure::Prepare(e)))?;
    let created = launched(launch, step, &prepared)?;
    let group = crate::process::group::register_prepared_group(
        prepared,
        created.pid,
        created.process.as_raw_handle() as HANDLE,
    );
    Ok(created.into_child(group))
}

/// The child, born suspended where a Job Object must hold it first: its
/// group's, and within that one of its own to carry a grant's process budget,
/// which would else bind the group's other stages.
fn launched(
    launch: Launch,
    step: &Step,
    prepared: &crate::process::group::PreparedGroup,
) -> Result<Created, Unstarted> {
    let grouped = crate::process::group::prepared_job(prepared);
    let own = launch.process_cap.then(own_job).transpose()?;
    let budgeted = own.as_ref().map(|job| job.as_raw_handle() as HANDLE);
    let jobs: Vec<HANDLE> = grouped.into_iter().chain(budgeted).collect();
    let created = spawn_inner(launch, step, !jobs.is_empty())?;
    if !jobs.is_empty() {
        created.enter(&jobs)?;
    }
    // An own job outlives this handle: it ends with its last member.
    drop(own);
    Ok(created)
}

fn budget_error(cause: BudgetSetFailure) -> Error {
    refused(LaunchFailure::Budget(BudgetFailure::SetBudget {
        limit: u64::from(crate::process::limits::ACTIVE_PROCESS_CAP).into(),
        cause,
    }))
}

fn invalid(step: PrepareStep, cause: PrepareInvalid) -> Error {
    refused(LaunchFailure::Prepare(PrepareFailure {
        step,
        cause: PrepareCause::Invalid(cause),
    }))
}

fn own_job() -> Result<OwnedHandle, Unstarted> {
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        let error = io::Error::last_os_error();
        return Err(budget_error(BudgetSetFailure::CreateJob(OsFailure::from(&error))).into());
    }
    // SAFETY: a fresh owning handle.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    crate::process::group::set_active_process_limit(
        job.as_raw_handle(),
        crate::process::limits::ACTIVE_PROCESS_CAP,
    )
    .map_err(|error| budget_error(BudgetSetFailure::SetJobLimit(OsFailure::from(&error))))?;
    Ok(job)
}

/// A process `CreateProcessW` made, suspended where a job must hold it
/// before it runs.
struct Created {
    process: OwnedHandle,
    thread: OwnedHandle,
    pid: u32,
    #[cfg(test)]
    confinement: Option<Box<dyn Confinement>>,
    #[cfg(test)]
    stdout: Option<std::fs::File>,
    #[cfg(test)]
    stderr: Option<std::fs::File>,
}

impl Created {
    /// Put the suspended child in `jobs`, each within the one before, then
    /// let it run; killed if either fails.
    fn enter(&self, jobs: &[HANDLE]) -> Result<(), Unstarted> {
        let fail = |step| {
            let error = io::Error::last_os_error();
            unsafe {
                windows_sys::Win32::System::Threading::TerminateProcess(
                    self.process.as_raw_handle(),
                    1,
                );
            }
            Unstarted::Refused(prepare_io(step, &error))
        };
        for &job in jobs {
            if unsafe { AssignProcessToJobObject(job, self.process.as_raw_handle()) } == 0 {
                return Err(fail(PrepareStep::AssignJob));
            }
        }
        if unsafe { ResumeThread(self.thread.as_raw_handle()) } == u32::MAX {
            return Err(fail(PrepareStep::ResumeThread));
        }
        Ok(())
    }

    /// The child, holding `group`, the Job it leads, if any.
    fn into_child(self, group: Option<GroupHandle>) -> ChildHandle {
        ChildHandle::from_windows_raw(RawChild::new(
            self.process,
            self.pid,
            group,
            #[cfg(test)]
            self.confinement,
            #[cfg(test)]
            self.stdout,
            #[cfg(test)]
            self.stderr,
        ))
    }
}

fn spawn_inner(launch: Launch, step: &Step, suspended: bool) -> Result<Created, Unstarted> {
    let stdin = ChildStdio::lower(launch.stdin, Stream::Stdin)
        .map_err(|e| prepare_io(PrepareStep::Stream(StandardStream::Stdin), &e))?;
    let stdout = ChildStdio::lower(launch.stdout, Stream::Stdout)
        .map_err(|e| prepare_io(PrepareStep::Stream(StandardStream::Stdout), &e))?;
    let stderr = if launch.stderr_to_stdout {
        drop(launch.stderr);
        // stdout owns this handle until CreateProcessW returns. The
        // inheritance list below admits the shared handle only once.
        ChildStdio {
            child: stdout.child,
            #[cfg(test)]
            parent_stdout: None,
            #[cfg(test)]
            parent_stderr: None,
            _owned_child: None,
        }
    } else {
        ChildStdio::lower(launch.stderr, Stream::Stderr)
            .map_err(|e| prepare_io(PrepareStep::Stream(StandardStream::Stderr), &e))?
    };

    let mut inherited = vec![stdin.child, stdout.child, stderr.child];
    #[cfg(test)]
    inherited.extend(launch.admitted.iter().map(|h| *h as HANDLE));
    inherited.sort();
    inherited.dedup();

    let mut cmdline = windows_args::make_command_line(
        launch.arg0.as_ref().unwrap_or(&launch.program),
        &launch.args,
    )
    .map_err(|e| refused(LaunchFailure::Prepare(e)))?;
    let application = wide_null(&launch.program).map_err(|e| {
        invalid(
            PrepareStep::Application(crate::path::shown(&launch.program)),
            e,
        )
    })?;
    let cwd = launch
        .cwd
        .as_ref()
        .map(|p| wide_null(p.as_os_str()))
        .transpose()
        .map_err(|e| {
            invalid(
                PrepareStep::WorkingDirectory(crate::path::shown(
                    launch.cwd.as_ref().expect("cwd validation requires cwd"),
                )),
                e,
            )
        })?;
    let mut env = environment_block(crate::host::vars_os(), launch.env)
        .map_err(|e| refused(LaunchFailure::Prepare(e)))?;

    // `launch.token` owns what the value points at and outlives CreateProcessW.
    let security_caps = launch.token.as_deref().map(ContainerToken::capabilities);
    let attr_count: u32 = if security_caps.is_some() { 2 } else { 1 };
    #[cfg(test)]
    let attr_count = attr_count + u32::from(launch.confinement.is_some());
    let mut attrs =
        AttributeList::new(attr_count).map_err(|e| prepare_io(PrepareStep::AttributeList, &e))?;
    attrs
        .update_handle_list(&inherited)
        .map_err(|e| prepare_io(PrepareStep::HandleList, &e))?;
    if let Some(value) = security_caps.as_ref() {
        attrs
            .update_security_capabilities(value)
            .map_err(|e| prepare_io(PrepareStep::SecurityCapabilities, &e))?;
    }
    #[cfg(test)]
    if let Some(confinement) = launch.confinement.as_deref() {
        attrs
            .update_security_environment(confinement.environment())
            .map_err(|e| prepare_io(PrepareStep::SecurityEnvironment, &e))?;
    }

    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = STARTUPINFOEXW_CB;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdin.child;
    startup.StartupInfo.hStdOutput = stdout.child;
    startup.StartupInfo.hStdError = stderr.child;
    startup.lpAttributeList = attrs.as_mut_ptr();

    let mut flags = CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    if !matches!(step, Step::Inherit) {
        flags |= CREATE_NEW_PROCESS_GROUP;
    }
    if suspended {
        flags |= CREATE_SUSPENDED;
    }

    let guard = crate::process::spawn_lock::lock_inheritance();
    let inheritable = InheritableHandles::set(&inherited)
        .map_err(|e| prepare_io(PrepareStep::HandleInheritance, &e))?;
    #[cfg(test)]
    crate::process::spawn_lock::test_phase::pause();
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            cmdline.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            env.as_mut_ptr() as *const _,
            cwd.as_ref().map_or(null(), std::vec::Vec::as_ptr),
            &raw const startup.StartupInfo,
            &raw mut pi,
        )
    };
    // Capture before flag restoration (or unlocking) can change last-error.
    let error = (ok == 0).then(io::Error::last_os_error);
    drop(inheritable);
    drop(guard);
    // Only `CreateProcessW`'s own failure is the program's.
    if let Some(error) = error {
        return Err(Unstarted::Program(error));
    }

    // SAFETY: CreateProcessW returned two fresh owning handles.
    Ok(Created {
        process: unsafe { OwnedHandle::from_raw_handle(pi.hProcess) },
        thread: unsafe { OwnedHandle::from_raw_handle(pi.hThread) },
        pid: pi.dwProcessId,
        #[cfg(test)]
        confinement: launch.confinement,
        #[cfg(test)]
        stdout: stdout.parent_stdout,
        #[cfg(test)]
        stderr: stderr.parent_stderr,
    })
}

/// Reject `.bat` and `.cmd`: `cmd.exe` reparses the command line, so
/// `CreateProcessW` quoting does not preserve batch arguments.
fn reject_batch(program: &OsStr) -> Result<(), Error> {
    if crate::path::is_batch_image(program) {
        return Err(refused(LaunchFailure::BatchImage(crate::path::shown(
            program,
        ))));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Stream {
    Stdin,
    Stdout,
    Stderr,
}

struct ChildStdio {
    child: HANDLE,
    #[cfg(test)]
    parent_stdout: Option<std::fs::File>,
    #[cfg(test)]
    parent_stderr: Option<std::fs::File>,
    _owned_child: Option<OwnedHandle>,
}

impl ChildStdio {
    fn lower(spec: StdioSpec, stream: Stream) -> io::Result<Self> {
        match spec {
            StdioSpec::Inherit => {
                let handle = match stream {
                    Stream::Stdin => unsafe {
                        windows_sys::Win32::System::Console::GetStdHandle(
                            windows_sys::Win32::System::Console::STD_INPUT_HANDLE,
                        )
                    },
                    Stream::Stdout => unsafe {
                        windows_sys::Win32::System::Console::GetStdHandle(
                            windows_sys::Win32::System::Console::STD_OUTPUT_HANDLE,
                        )
                    },
                    Stream::Stderr => unsafe {
                        windows_sys::Win32::System::Console::GetStdHandle(
                            windows_sys::Win32::System::Console::STD_ERROR_HANDLE,
                        )
                    },
                };
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    return Self::null();
                }
                Ok(Self {
                    child: handle,
                    #[cfg(test)]
                    parent_stdout: None,
                    #[cfg(test)]
                    parent_stderr: None,
                    _owned_child: None,
                })
            }
            StdioSpec::Null => Self::null(),
            #[cfg(test)]
            StdioSpec::Piped => Self::piped(stream),
            StdioSpec::Owned(handle) => {
                let raw = handle.as_raw_handle() as HANDLE;
                Ok(Self {
                    child: raw,
                    #[cfg(test)]
                    parent_stdout: None,
                    #[cfg(test)]
                    parent_stderr: None,
                    _owned_child: Some(handle),
                })
            }
        }
    }

    fn null() -> io::Result<Self> {
        let handle = OwnedHandle::from(crate::path::open_discard()?);
        let raw = handle.as_raw_handle() as HANDLE;
        Ok(Self {
            child: raw,
            #[cfg(test)]
            parent_stdout: None,
            #[cfg(test)]
            parent_stderr: None,
            _owned_child: Some(handle),
        })
    }

    #[cfg(test)]
    fn piped(stream: Stream) -> io::Result<Self> {
        let (reader, writer) = crate::process::cloexec_pipe()?;
        match stream {
            Stream::Stdin => {
                let raw = reader.as_raw_handle() as HANDLE;
                Ok(Self {
                    child: raw,
                    parent_stdout: None,
                    parent_stderr: None,
                    _owned_child: Some(pipe_reader_to_owned(reader)),
                })
            }
            Stream::Stdout => {
                let raw = writer.as_raw_handle() as HANDLE;
                let parent = pipe_reader_to_file(reader);
                Ok(Self {
                    child: raw,
                    parent_stdout: Some(parent),
                    parent_stderr: None,
                    _owned_child: Some(pipe_writer_to_owned(writer)),
                })
            }
            Stream::Stderr => {
                let raw = writer.as_raw_handle() as HANDLE;
                let parent = pipe_reader_to_file(reader);
                Ok(Self {
                    child: raw,
                    parent_stdout: None,
                    parent_stderr: Some(parent),
                    _owned_child: Some(pipe_writer_to_owned(writer)),
                })
            }
        }
    }
}

#[cfg(test)]
fn pipe_reader_to_owned(reader: os_pipe::PipeReader) -> OwnedHandle {
    OwnedHandle::from(reader)
}

#[cfg(test)]
fn pipe_writer_to_owned(writer: os_pipe::PipeWriter) -> OwnedHandle {
    OwnedHandle::from(writer)
}

#[cfg(test)]
fn pipe_reader_to_file(reader: os_pipe::PipeReader) -> std::fs::File {
    std::fs::File::from(OwnedHandle::from(reader))
}

struct AttributeList {
    buf: Vec<u8>,
}

impl AttributeList {
    /// Allocate for exactly `attribute_count` entries — Win32 sizes the
    /// buffer up front, so it must match the `update_*` calls that follow.
    fn new(attribute_count: u32) -> io::Result<Self> {
        let mut bytes = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), attribute_count, 0, &raw mut bytes);
        }
        let mut buf = vec![0; bytes];
        let ok = unsafe {
            InitializeProcThreadAttributeList(
                buf.as_mut_ptr().cast(),
                attribute_count,
                0,
                &raw mut bytes,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { buf })
    }

    fn as_mut_ptr(&mut self) -> *mut std::ffi::c_void {
        self.buf.as_mut_ptr().cast()
    }

    fn update_handle_list(&mut self, handles: &[HANDLE]) -> io::Result<()> {
        let ok = unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                null_mut(),
                null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn update_security_capabilities(&mut self, value: &SECURITY_CAPABILITIES) -> io::Result<()> {
        let ok = unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                std::ptr::from_ref::<SECURITY_CAPABILITIES>(value).cast(),
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                null_mut(),
                null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
impl AttributeList {
    /// The list keeps a pointer to `environment`, which must outlive its use.
    fn update_security_environment(&mut self, environment: &HANDLE) -> io::Result<()> {
        // SAFETY: the list is initialised, and the value is as long as it is told.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT as usize,
                std::ptr::from_ref(environment).cast(),
                size_of::<HANDLE>(),
                null_mut(),
                null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.as_mut_ptr());
        }
    }
}

struct InheritableHandles<'a>(&'a [HANDLE]);

impl<'a> InheritableHandles<'a> {
    fn set(handles: &'a [HANDLE]) -> io::Result<Self> {
        for &handle in handles {
            let ok =
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
            if ok == 0 {
                let error = io::Error::last_os_error();
                for &done in handles.iter().take_while(|h| **h != handle) {
                    unsafe {
                        SetHandleInformation(done, HANDLE_FLAG_INHERIT, 0);
                    }
                }
                return Err(error);
            }
        }
        Ok(Self(handles))
    }
}

impl Drop for InheritableHandles<'_> {
    fn drop(&mut self) {
        for &handle in self.0 {
            unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn wide_null(s: &OsStr) -> Result<Vec<u16>, PrepareInvalid> {
    windows_args::ensure_no_nuls(s)?;
    Ok(s.encode_wide().chain([0]).collect())
}

/// `host`'s variables under `edits`. Windows' own `=C:` entries, the current
/// directory of each drive, pass through, but no edit may name one.
fn environment_block(
    host: impl IntoIterator<Item = (OsString, OsString)>,
    edits: std::collections::BTreeMap<EnvKey, EnvEdit>,
) -> Result<Vec<u16>, PrepareFailure> {
    let host = host.into_iter().map(|(k, v)| (env_key(&k), v));
    let mut env: std::collections::BTreeMap<EnvKey, OsString> = host.collect();
    for (k, edit) in edits {
        let shown = || crate::text::quote_native(&k.original);
        variable_name(&k.original).map_err(|cause| PrepareFailure {
            step: PrepareStep::EnvironmentKey(shown()),
            cause: PrepareCause::Invalid(cause),
        })?;
        match edit {
            EnvEdit::Set(v) => {
                windows_args::ensure_no_nuls(&v).map_err(|cause| PrepareFailure {
                    step: PrepareStep::EnvironmentValue(shown()),
                    cause: PrepareCause::Invalid(cause),
                })?;
                env.insert(k, v);
            }
            EnvEdit::Remove => {
                env.remove(&k);
            }
        }
    }
    let mut block = Vec::new();
    for (k, v) in env {
        block.extend(k.original.encode_wide());
        block.push(u16::from(b'='));
        block.extend(v.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// In the block a name ends at its first `=`, and an entry at a NUL.
fn variable_name(name: &OsStr) -> Result<(), PrepareInvalid> {
    windows_args::ensure_no_nuls(name)?;
    if name.is_empty() || name.as_encoded_bytes().contains(&b'=') {
        return Err(PrepareInvalid::VariableName);
    }
    Ok(())
}

pub(crate) struct RawChild {
    process: OwnedHandle,
    pid: u32,
    /// The Job this child leads, registered before it was wrapped.
    group: Option<GroupHandle>,
    #[cfg(test)]
    _confinement: Option<Box<dyn Confinement>>,
    #[cfg(test)]
    stdout: Option<std::fs::File>,
    #[cfg(test)]
    stderr: Option<std::fs::File>,
}

impl RawChild {
    pub(crate) fn new(
        process: OwnedHandle,
        pid: u32,
        group: Option<GroupHandle>,
        #[cfg(test)] confinement: Option<Box<dyn Confinement>>,
        #[cfg(test)] stdout: Option<std::fs::File>,
        #[cfg(test)] stderr: Option<std::fs::File>,
    ) -> Self {
        Self {
            process,
            pid,
            group,
            #[cfg(test)]
            _confinement: confinement,
            #[cfg(test)]
            stdout,
            #[cfg(test)]
            stderr,
        }
    }

    pub(crate) fn id(&self) -> u32 {
        self.pid
    }

    pub(crate) fn group(&self) -> Option<GroupHandle> {
        self.group.clone()
    }

    /// The child's own handle, for the reaper to wait on.
    pub(crate) fn into_process(self) -> OwnedHandle {
        self.process
    }

    pub(crate) fn raw_process_handle(&self) -> HANDLE {
        self.process.as_raw_handle() as HANDLE
    }

    pub(crate) fn kill(&mut self) -> io::Result<()> {
        let ok = unsafe {
            windows_sys::Win32::System::Threading::TerminateProcess(
                self.raw_process_handle(),
                KILL_EXIT_CODE as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn take_stdout(&mut self) -> Option<Box<dyn std::io::Read + Send>> {
        self.stdout
            .take()
            .map(|stdout| Box::new(stdout) as Box<dyn std::io::Read + Send>)
    }

    #[cfg(test)]
    pub(crate) fn take_stderr(&mut self) -> Option<Box<dyn std::io::Read + Send>> {
        self.stderr
            .take()
            .map(|stderr| Box::new(stderr) as Box<dyn std::io::Read + Send>)
    }

    /// Block until exit and read the status.
    fn wait_and_exit_status(&self) -> io::Result<std::process::ExitStatus> {
        let r = unsafe { WaitForSingleObject(self.raw_process_handle(), INFINITE) };
        if r != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        self.exit_status()
    }

    #[allow(
        clippy::needless_pass_by_ref_mut,
        reason = "mirrors `ChildHandle::reap`, whose `std::process::Child` arm calls the raw `Child::wait`; reaping is an exclusive act even where Windows performs it through a shared handle"
    )]
    pub(crate) fn reap(&mut self) -> io::Result<std::process::ExitStatus> {
        self.wait_and_exit_status()
    }

    fn exit_status(&self) -> io::Result<std::process::ExitStatus> {
        use std::os::windows::process::ExitStatusExt;
        let mut code = 0;
        let ok = unsafe { GetExitCodeProcess(self.raw_process_handle(), &raw mut code) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(std::process::ExitStatus::from_raw(code))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
