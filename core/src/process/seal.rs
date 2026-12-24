//! A process whose memory no other process of its user may read.

/// Make this process non-dumpable, so its `/proc/<pid>/{environ,mem,maps}`
/// belong to root. `execve` restores dumpability, so children are unaffected.
///
/// # Panics
/// If the kernel refuses, as only a syscall filter makes it.
#[cfg(target_os = "linux")]
pub fn seal() {
    use rustix::process::{DumpableBehavior, set_dumpable_behavior};
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .expect("a syscall filter forbids PR_SET_DUMPABLE");
}

#[cfg(not(target_os = "linux"))]
pub fn seal() {}
