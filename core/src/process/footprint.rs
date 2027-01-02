//! The memory of this process, and of the programs beneath it, in bytes.

use crate::data::datum::Datum;
#[cfg(target_os = "linux")]
use crate::site::{Silent, site};

/// `None` where this system will not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub struct Footprint {
    pub own: Option<u64>,
    pub programs: Option<u64>,
}

impl Footprint {
    pub(crate) fn measure() -> Self {
        Self {
            own: own_memory(),
            programs: programs_memory(),
        }
    }
}

/// The memory that is this process's own, so that a sum over processes counts
/// no shared file or library twice.
#[cfg(target_os = "linux")]
pub fn own_memory() -> Option<u64> {
    rss_anon(&status("self")?)
}

/// The memory that is this process's own, so that a sum over processes counts
/// no shared file or library twice.
#[cfg(target_os = "macos")]
pub fn own_memory() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::uninit();
    let (pid, buffer) = (std::process::id().cast_signed(), usage.as_mut_ptr().cast());
    // SAFETY: under `RUSAGE_INFO_V0` the call writes one `rusage_info_v0`
    // through the pointer, which C spells `rusage_info_t *`.
    let failed = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, buffer) };
    // SAFETY: a call that succeeds has written the whole struct.
    (failed == 0).then(|| unsafe { usage.assume_init() }.ri_phys_footprint)
}

/// The memory that is this process's own, so that a sum over processes counts
/// no shared file or library twice.
#[cfg(windows)]
pub fn own_memory() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = u32::try_from(size_of_val(&counters)).ok()?;
    let buffer = (&raw mut counters).cast();
    // SAFETY: the pseudo-handle is always good, and the call writes at most
    // `size` bytes, which `counters` holds.
    let done = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), buffer, size) };
    u64::try_from(counters.PrivateUsage)
        .ok()
        .filter(|_| done != 0)
}

#[cfg(not(target_os = "linux"))]
fn programs_memory() -> Option<u64> {
    None
}

/// One walk of `/proc`; a process that ends during it is left out.
#[cfg(target_os = "linux")]
fn programs_memory() -> Option<u64> {
    let processes = site!(Silent::ProcMemory, std::fs::read_dir("/proc"))
        .ok()?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name();
            let pid: u32 = crate::path::utf8(name.as_ref()).ok()?.parse().ok()?;
            let status = status(pid)?;
            let parent: u32 = field(&status, "PPid")?.parse().ok()?;
            // A zombie has no `RssAnon`, and holds none.
            Some((parent, (pid, rss_anon(&status).unwrap_or(0))))
        });
    Some(beneath(std::process::id(), processes))
}

#[cfg(target_os = "linux")]
fn status(who: impl std::fmt::Display) -> Option<String> {
    let path = format!("/proc/{who}/status");
    let bytes = site!(Silent::ProcMemory, std::fs::read(path)).ok()?;
    // A process may name itself in bytes that are not UTF-8.
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(target_os = "linux")]
fn field<'a>(status: &'a str, name: &str) -> Option<&'a str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
        .map(str::trim)
}

#[cfg(target_os = "linux")]
fn rss_anon(status: &str) -> Option<u64> {
    let kib: u64 = field(status, "RssAnon")?
        .strip_suffix(" kB")?
        .parse()
        .ok()?;
    kib.checked_mul(1024)
}

/// The sum over all that descends from `root`, given `(parent, (pid, bytes))`.
#[cfg(target_os = "linux")]
fn beneath(root: u32, processes: impl Iterator<Item = (u32, (u32, u64))>) -> u64 {
    let mut children = std::collections::HashMap::<u32, Vec<(u32, u64)>>::new();
    for (parent, child) in processes {
        children.entry(parent).or_default().push(child);
    }
    let mut parents = vec![root];
    let mut sum = 0;
    // Each list is taken once: a pid reused during the walk cannot make it loop.
    while let Some(parent) = parents.pop() {
        for (pid, bytes) in children.remove(&parent).unwrap_or_default() {
            sum += bytes;
            parents.push(pid);
        }
    }
    sum
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn memory_written_is_counted_as_own() {
        let before = own_memory().unwrap();
        let written = std::hint::black_box(vec![1u8; 32 << 20]);
        let after = own_memory().unwrap();
        drop(written);
        assert!(after >= before + 16 * MIB, "{before} then {after}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_grandchild_is_counted_among_the_programs() {
        use std::io::Read as _;
        use std::process::{Command, Stdio};

        // `dd` fills its buffer, then waits on the pipe that nobody drains.
        let mut shell = crate::process::spawn(
            Command::new("sh")
                .args(["-c", "dd if=/dev/zero bs=32M; :"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .unwrap();
        let mut pipe = shell.stdout.take().unwrap();
        pipe.read_exact(&mut [0]).unwrap();
        let programs = Footprint::measure().programs.unwrap();
        drop(pipe);
        shell.wait().unwrap();
        assert!(programs >= 24 * MIB, "{programs}");
    }
}
