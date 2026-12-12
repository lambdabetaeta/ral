macro_rules! scratch {
    () => {
        "/tmp"
    };
}

macro_rules! cgroup_mount {
    () => {
        "/sys/fs/cgroup"
    };
}

macro_rules! exec_tree {
    () => {
        "/ral-exec"
    };
}

pub const WORK: &str = "/work";
pub const SCRATCH: &str = scratch!();
/// Every guest command's `HOME`, owned by [`GUEST_ID`].
pub const HOME: &str = concat!(scratch!(), "/home");
/// The uid and gid every guest command runs as.
pub const GUEST_ID: u32 = 100_000;
/// The guest's one cgroup2 mount.
pub const CGROUP_MOUNT: &str = cgroup_mount!();
/// Every guest command's tree, as `/proc/<pid>/cgroup` names it: a session's
/// commands live in `session-<n>/exec-<k>`; survivors share `detached`.
pub const EXEC_TREE: &str = exec_tree!();
pub const EXEC_CGROUP: &str = concat!(cgroup_mount!(), exec_tree!());
/// The one leaf every `detach`ed command shares, beyond every session.
pub const DETACHED_CGROUP: &str = concat!(cgroup_mount!(), exec_tree!(), "/detached");
pub const EXEC_CONTROLLERS: &str = "+memory +pids +cpu";
pub const ENGINE_FLAG: &str = "--guest-engine";
pub const ENGINE_FD: i32 = 3;

/// Session `n`'s directory: one engine's commands, killed when it exits.
#[must_use]
pub fn session_cgroup(n: u64) -> String {
    format!("{EXEC_CGROUP}/session-{n}")
}
