//! `CreateProcessSecurityEnvironment` and a launch under it: suspended, with a
//! handle list, and in two nested jobs before it runs.

use crate::policy::Policy;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    ACL, CreateRestrictedToken, GetSecurityDescriptorDacl, LUA_TOKEN, SID_AND_ATTRIBUTES,
    SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL,
    TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenDefaultDacl, TokenIntegrityLevel,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows_sys::core::{HRESULT, PCSTR, s, w};

/// `ProcThreadAttributeSecurityEnvironment` (35) as an input attribute; its
/// value is a pointer to the environment's handle.
const PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT: u32 = 35 | 0x0002_0000;

type Create = unsafe extern "system" fn(*const c_void, u32, u32, *mut HANDLE) -> HRESULT;
type Close = unsafe extern "system" fn(HANDLE);
type VersionSupported = unsafe extern "system" fn(u32, *mut u8, *mut u32) -> HRESULT;
type QuerySupport = unsafe extern "system" fn(*mut u64) -> HRESULT;

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Name the call that failed.
fn at<T>(step: &str, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{step}: {error}")))
}

pub fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn succeeded(result: HRESULT) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::from_raw_os_error(result))
    } else {
        Ok(())
    }
}

fn export(name: PCSTR) -> io::Result<unsafe extern "system" fn() -> isize> {
    // SAFETY: both names are NUL-terminated literals; the module is never freed.
    unsafe {
        let module = LoadLibraryExW(
            w!("processmodel.dll"),
            null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        check(i32::from(!module.is_null()))?;
        GetProcAddress(module, name).ok_or_else(io::Error::last_os_error)
    }
}

/// The newest minor version of policy 1 and the support flags, as Windows tells them.
pub fn support() -> io::Result<String> {
    let version = at(
        "IsProcessSecurityEnvironmentVersionSupported",
        export(s!("IsProcessSecurityEnvironmentVersionSupported")),
    )?;
    let query = at(
        "QueryProcessSecurityEnvironmentSupport",
        export(s!("QueryProcessSecurityEnvironmentSupport")),
    )?;
    let (mut available, mut minor, mut flags) = (0u8, 0u32, 0u64);
    // SAFETY: the exports have these signatures (microsoft/mxc, secenv.rs), and
    // every pointer is to a local.
    unsafe {
        let version: VersionSupported = std::mem::transmute(version);
        let query: QuerySupport = std::mem::transmute(query);
        succeeded(version(1, &raw mut available, &raw mut minor))?;
        succeeded(query(&raw mut flags))?;
    }
    Ok(format!(
        "policy version 1.{minor} (available: {available}), support flags {flags:#x}"
    ))
}

/// A policy in force for every process launched under it, until dropped.
pub struct SecurityEnvironment {
    handle: HANDLE,
    close: Close,
}

impl SecurityEnvironment {
    pub fn new(policy: &Policy) -> io::Result<Self> {
        let create = at(
            "CreateProcessSecurityEnvironment",
            export(s!("CreateProcessSecurityEnvironment")),
        )?;
        let close = at(
            "CloseProcessSecurityEnvironment",
            export(s!("CloseProcessSecurityEnvironment")),
        )?;
        let bytes = policy.encode();
        let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let mut handle = null_mut();
        // SAFETY: the exports have these signatures (microsoft/mxc, secenv.rs);
        // `bytes` outlives the call and `handle` is a local.
        let (result, close) = unsafe {
            let create: Create = std::mem::transmute(create);
            let close: Close = std::mem::transmute(close);
            (
                create(bytes.as_ptr().cast(), length, 0, &raw mut handle),
                close,
            )
        };
        at("CreateProcessSecurityEnvironment", succeeded(result))?;
        Ok(Self { handle, close })
    }
}

impl Drop for SecurityEnvironment {
    fn drop(&mut self) {
        // SAFETY: the handle came from the matching create and is closed once.
        unsafe { (self.close)(self.handle) }
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: a null list asks for the size; the second call gets that many
        // bytes, aligned for pointers.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &raw mut size);
            let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
            check(InitializeProcThreadAttributeList(
                list.as_mut_ptr().cast(),
                count,
                0,
                &raw mut size,
            ))?;
            Ok(Self(list))
        }
    }

    /// # Safety
    /// `value` must outlive `self`: the list keeps the pointer.
    unsafe fn set(&mut self, attribute: u32, value: *const c_void, size: usize) -> io::Result<()> {
        // SAFETY: the list is initialised; the caller answers for `value`.
        check(unsafe {
            UpdateProcThreadAttribute(
                self.0.as_mut_ptr().cast(),
                0,
                attribute as usize,
                value,
                size,
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: `new` initialised the list.
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
    }
}

pub struct Launch<'a> {
    pub program: &'a Path,
    /// The rest of the command line, as written.
    pub arguments: &'a str,
    pub directory: &'a Path,
    /// Variables set over this process's own.
    pub variables: &'a [(&'a str, String)],
    pub policy: Option<&'a Policy>,
    /// The user to run as, if not this process's own.
    pub token: Option<&'a OwnedHandle>,
}

pub struct Child {
    process: OwnedHandle,
    jobs: [OwnedHandle; 2],
    input: Option<File>,
    lines: mpsc::Receiver<String>,
    _environment: Option<SecurityEnvironment>,
}

pub struct Ended {
    pub code: u32,
    pub lines: Vec<String>,
}

fn job() -> io::Result<OwnedHandle> {
    // SAFETY: an unnamed job with default attributes; the handle is fresh.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        check(i32::from(!job.is_null()))?;
        Ok(OwnedHandle::from_raw_handle(job))
    }
}

impl Launch<'_> {
    pub fn start(&self) -> io::Result<Child> {
        let environment = self.policy.map(SecurityEnvironment::new).transpose()?;
        let (child_input, input) = io::pipe()?;
        let (output, child_output) = io::pipe()?;
        let (child_input, child_output) = (
            OwnedHandle::from(child_input),
            OwnedHandle::from(child_output),
        );
        let given = [child_input.as_raw_handle(), child_output.as_raw_handle()];

        let mut attributes = Attributes::new(2)?;
        // SAFETY: the pipe ends are live; `given` and `environment` outlive
        // `attributes`, which this function drops.
        unsafe {
            for handle in given {
                check(SetHandleInformation(
                    handle,
                    HANDLE_FLAG_INHERIT,
                    HANDLE_FLAG_INHERIT,
                ))?;
            }
            let result = attributes.set(
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                given.as_ptr().cast(),
                size_of_val(&given),
            );
            at("the handle list attribute", result)?;
            if let Some(environment) = &environment {
                let result = attributes.set(
                    PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT,
                    (&raw const environment.handle).cast(),
                    size_of::<HANDLE>(),
                );
                at("the security environment attribute", result)?;
            }
        }

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = given[0];
        startup.StartupInfo.hStdOutput = given[1];
        startup.StartupInfo.hStdError = given[1];
        startup.lpAttributeList = attributes.0.as_mut_ptr().cast();

        let application = wide(self.program);
        let mut line = wide(format!("\"{}\" {}", self.program.display(), self.arguments));
        let directory = wide(self.directory);
        let block = environment_block(self.variables);
        let flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
        let mut made = PROCESS_INFORMATION::default();
        let (block, startup) = (block.as_ptr().cast(), &raw const startup.StartupInfo);
        // SAFETY: every buffer is NUL-terminated and outlives the call.
        let ok = unsafe {
            match self.token {
                None => CreateProcessW(
                    application.as_ptr(),
                    line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    flags,
                    block,
                    directory.as_ptr(),
                    startup,
                    &raw mut made,
                ),
                Some(token) => CreateProcessAsUserW(
                    token.as_raw_handle(),
                    application.as_ptr(),
                    line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    flags,
                    block,
                    directory.as_ptr(),
                    startup,
                    &raw mut made,
                ),
            }
        };
        let created = at("CreateProcess", check(ok));
        drop(attributes); // before `environment`, which they point at, moves
        created?;
        // SAFETY: the call returned two fresh handles.
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(made.hProcess),
                OwnedHandle::from_raw_handle(made.hThread),
            )
        };

        let run = || -> io::Result<[OwnedHandle; 2]> {
            let jobs = [job()?, job()?];
            for job in &jobs {
                // SAFETY: both handles are live, and the child has not yet run.
                at(
                    "AssignProcessToJobObject",
                    check(unsafe {
                        AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle())
                    }),
                )?;
            }
            // SAFETY: the thread is the child's first, still suspended.
            let resumed = unsafe { ResumeThread(thread.as_raw_handle()) } != u32::MAX;
            at("ResumeThread", check(i32::from(resumed)))?;
            Ok(jobs)
        };
        let jobs = run().inspect_err(|_| {
            // SAFETY: the process handle is live.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        })?;

        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
                let _ = sender.send(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
        });
        Ok(Child {
            process,
            jobs,
            input: Some(File::from(OwnedHandle::from(input))),
            lines,
            _environment: environment,
        })
    }
}

impl Child {
    /// The child's next line, while it runs.
    pub fn line(&self, limit: Duration) -> io::Result<String> {
        self.lines.recv_timeout(limit).map_err(io::Error::other)
    }

    /// Write all of the child's input and end it, not waiting for the child to
    /// read: one that has ended leaves the write to fail, and shows it by its silence.
    pub fn tell(&mut self, text: String) {
        if let Some(mut input) = self.input.take() {
            std::thread::spawn(move || input.write_all(text.as_bytes()));
        }
    }

    /// Wait for the child, then end whatever it left running.
    pub fn finish(mut self, limit: Duration) -> io::Result<Ended> {
        self.input = None;
        let (process, mut code) = (self.process.as_raw_handle(), 0);
        // SAFETY: the handles are live and `code` is a local.
        let in_time = unsafe {
            let in_time = WaitForSingleObject(process, limit.as_millis() as u32) == WAIT_OBJECT_0;
            TerminateJobObject(self.jobs[0].as_raw_handle(), 1);
            check(GetExitCodeProcess(process, &raw mut code))?;
            in_time
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let left = || deadline.saturating_duration_since(Instant::now());
        let lines: Vec<String> =
            std::iter::from_fn(|| self.lines.recv_timeout(left()).ok()).collect();
        if in_time {
            Ok(Ended { code, lines })
        } else {
            Err(io::Error::other(format!(
                "still running after {limit:?}, having said {lines:?}"
            )))
        }
    }
}

/// This process's variables with `over` set over them, sorted by upper-cased name.
fn environment_block(over: &[(&str, String)]) -> Vec<u16> {
    let own = std::env::vars_os();
    let over = over
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
    let all: BTreeMap<OsString, (OsString, OsString)> = own
        .chain(over)
        .map(|(name, value)| (name.to_ascii_uppercase(), (name, value)))
        .collect();
    let entries = all.values().flat_map(|(name, value)| {
        name.encode_wide()
            .chain([u16::from(b'=')])
            .chain(value.encode_wide())
            .chain([0])
            .collect::<Vec<_>>()
    });
    entries.chain([0]).collect()
}

/// This user without the administrators' rights, as an ordinary program holds them.
pub fn filtered_token() -> io::Result<OwnedHandle> {
    let access = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    let (mut own, mut filtered) = (null_mut(), null_mut());
    // SAFETY: every pointer is to a local; each new handle is owned at once.
    let filtered = unsafe {
        check(OpenProcessToken(GetCurrentProcess(), access, &raw mut own))?;
        let own = OwnedHandle::from_raw_handle(own);
        check(CreateRestrictedToken(
            own.as_raw_handle(),
            LUA_TOKEN,
            0,
            null(),
            0,
            null(),
            0,
            null(),
            &raw mut filtered,
        ))?;
        OwnedHandle::from_raw_handle(filtered)
    };
    // SAFETY: the SID and descriptor are freed after their last use, and each
    // structure is passed with its own size.
    unsafe {
        let mut medium = null_mut();
        check(ConvertStringSidToSidW(w!("S-1-16-8192"), &raw mut medium))?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: medium,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        let labelled = check(SetTokenInformation(
            filtered.as_raw_handle(),
            TokenIntegrityLevel,
            (&raw const label).cast(),
            size_of_val(&label) as u32,
        ));
        LocalFree(medium);
        at("the token's integrity level", labelled)?;

        // The administrator's default grants only administrators, so the child could not open its own objects.
        let (mut descriptor, mut acl) = (null_mut(), null_mut::<ACL>());
        let (mut present, mut defaulted) = (0, 0);
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:(A;;GA;;;WD)"),
            SDDL_REVISION_1,
            &raw mut descriptor,
            null_mut(),
        ))?;
        let granted = check(GetSecurityDescriptorDacl(
            descriptor,
            &raw mut present,
            &raw mut acl,
            &raw mut defaulted,
        ))
        .and_then(|()| {
            let default = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
            check(SetTokenInformation(
                filtered.as_raw_handle(),
                TokenDefaultDacl,
                (&raw const default).cast(),
                size_of_val(&default) as u32,
            ))
        });
        LocalFree(descriptor);
        at("the token's default access", granted)?;
    }
    Ok(filtered)
}
