macro_rules! scratch {
    () => {
        "/tmp"
    };
}

pub const WORK: &str = "/work";
pub const SCRATCH: &str = scratch!();
/// Every guest command's `HOME`, owned by [`GUEST_ID`].
pub const HOME: &str = concat!(scratch!(), "/home");
/// The uid and gid every guest command runs as.
pub const GUEST_ID: u32 = 100_000;
/// Kept commands live in `engine-<pid>/exec-<seq>`; survivors share `detached`.
pub const EXEC_CGROUP: &str = "/sys/fs/cgroup/ral-exec";
pub const EXEC_CONTROLLERS: &str = "+memory +pids +cpu";
pub const ENGINE_FLAG: &str = "--guest-engine";
pub const ENGINE_FD: i32 = 3;
