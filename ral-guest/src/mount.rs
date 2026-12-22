//! Mount parents before descendants; root assembly precedes this plan.

use std::ffi::CStr;

use rustix::fs::{Mode, mkdir};
use rustix::io::Errno;
use rustix::mount::{
    MountFlags, MountPropagationFlags, mount, mount_bind, mount_change, mount_remount,
};

use crate::cgroup::Cgroup;
use crate::engine::ENGINE_CGROUP;
use guest_abi::layout::{
    CGROUP_MOUNT, DETACHED_CGROUP, EXEC_CGROUP, GUEST_ID, HOME, SCRATCH, WORK,
};

/// Root-only: it holds the stage and `/work`'s writable alias.
pub(crate) const PRIVATE: &str = "/run/ral";
/// Where a share is mounted before its idle-mark check, out of every unprivileged process's sight.
pub(crate) const STAGE: &str = "/run/ral/stage";
/// The writable alias of `/work`, where PID 1 creates and removes mountpoints.
pub(crate) const ALIAS: &str = "/run/ral/work";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Options {
    None,
    Fixed(&'static CStr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mount {
    pub(crate) source: String,
    pub(crate) target: &'static str,
    pub(crate) fstype: &'static str,
    pub(crate) flags: MountFlags,
    pub(crate) data: Options,
}

impl Mount {
    pub(crate) fn apply(&self) -> Result<(), String> {
        ensure_dir(self.target)?;
        match &self.data {
            Options::None => self.mount_with(None),
            Options::Fixed(options) => self.mount_with(Some(options)),
        }
    }

    fn mount_with(&self, data: Option<&CStr>) -> Result<(), String> {
        mount(
            self.source.as_str(),
            self.target,
            self.fstype,
            self.flags,
            data,
        )
        .map_err(|err| {
            format!(
                "could not mount {} ({}) at {}: {err}",
                self.source, self.fstype, self.target
            )
        })
    }
}

pub(crate) fn ensure_dir(path: &str) -> Result<(), String> {
    match mkdir(path, Mode::from_raw_mode(0o755)) {
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(err) => Err(format!("could not create {path}: {err}")),
    }
}

pub(crate) fn dev() -> Mount {
    Mount {
        source: "devtmpfs".into(),
        target: "/dev",
        fstype: "devtmpfs",
        flags: MountFlags::NOSUID,
        data: Options::Fixed(c"mode=0755"),
    }
}

/// /proc must precede `Boot::read`, which reads /proc/cmdline.
pub(crate) fn procfs() -> Mount {
    Mount {
        source: "proc".into(),
        target: "/proc",
        fstype: "proc",
        flags: MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
        data: Options::None,
    }
}

/// Mount parents first; /tmp stays executable for office and build tooling.
pub(crate) fn plan() -> Vec<Mount> {
    let kernel = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    let scratch = MountFlags::NOSUID | MountFlags::NODEV;
    vec![
        Mount {
            source: "sysfs".into(),
            target: "/sys",
            fstype: "sysfs",
            flags: kernel,
            data: Options::None,
        },
        dev(),
        // gid 5 is tty in the rootfs; ptmxmode permits /dev/ptmx without a helper.
        Mount {
            source: "devpts".into(),
            target: "/dev/pts",
            fstype: "devpts",
            flags: MountFlags::NOSUID | MountFlags::NOEXEC,
            data: Options::Fixed(c"mode=0620,gid=5,ptmxmode=0666"),
        },
        Mount {
            source: "tmpfs".into(),
            target: "/dev/shm",
            fstype: "tmpfs",
            flags: scratch,
            data: Options::Fixed(c"mode=1777"),
        },
        Mount {
            source: "tmpfs".into(),
            target: "/run",
            fstype: "tmpfs",
            flags: scratch,
            data: Options::Fixed(c"mode=0755"),
        },
        Mount {
            source: "tmpfs".into(),
            target: SCRATCH,
            fstype: "tmpfs",
            flags: scratch,
            data: Options::Fixed(c"mode=1777"),
        },
        // nsdelegate lets the engine hand a command a subtree without handing it the root.
        Mount {
            source: "cgroup2".into(),
            target: CGROUP_MOUNT,
            fstype: "cgroup2",
            flags: kernel,
            data: Options::Fixed(c"nsdelegate"),
        },
    ]
}

/// The tmpfs behind `/work`; mode 0755 lets every process traverse `/work`.
pub(crate) fn alias() -> Mount {
    Mount {
        source: "tmpfs".into(),
        target: ALIAS,
        fstype: "tmpfs",
        flags: MountFlags::NOSUID | MountFlags::NODEV,
        data: Options::Fixed(c"mode=0755"),
    }
}

/// `/work` is a read-only view of [`alias`]; shared folders are mounted on the view.
/// Private propagation lets `MS_MOVE` take a staged share out of `/run/ral`.
pub(crate) fn work() -> Result<(), String> {
    mount_change(
        "/",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )
    .map_err(|err| format!("could not make the guest's mounts private: {err}"))?;
    for dir in [PRIVATE, STAGE] {
        mkdir(dir, Mode::from_raw_mode(0o700))
            .map_err(|err| format!("could not create the root-only directory {dir}: {err}"))?;
    }
    alias().apply()?;
    ensure_dir(WORK)?;
    mount_bind(ALIAS, WORK).map_err(|err| format!("could not show {ALIAS} at {WORK}: {err}"))?;
    let view = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV;
    mount_remount(WORK, MountFlags::BIND | view, c"")
        .map_err(|err| format!("could not make {WORK} read-only, nosuid and nodev: {err}"))
}

/// Delegate the controllers every command requires; failure refuses uncapped execution.
/// Engines live beside commands, so maintenance can freeze them alone.
/// Init makes each session below `ral-exec`; engines make no cgroup of their own.
pub(crate) fn cgroups() -> Result<(), String> {
    Cgroup::open(CGROUP_MOUNT)?.delegate()?;
    ensure_dir(EXEC_CGROUP)?;
    Cgroup::open(EXEC_CGROUP)?.delegate()?;
    ensure_dir(DETACHED_CGROUP)?;
    ensure_dir(ENGINE_CGROUP)
}

pub(crate) fn ensure_scratch() -> Result<(), String> {
    let tmp = format!("{SCRATCH}/tmp");
    let tmp_mode = Mode::from_raw_mode(0o1777);
    mkdir(tmp.as_str(), tmp_mode).map_err(|err| {
        format!("could not create the guest scratch's temp directory {tmp}: {err}")
    })?;
    rustix::fs::chmod(tmp.as_str(), tmp_mode).map_err(|err| {
        format!("could not make {tmp} writable for guest commands with sticky mode 1777: {err}")
    })?;

    let home_mode = Mode::from_raw_mode(0o755);
    mkdir(HOME, home_mode)
        .map_err(|err| format!("could not create the guest home directory {HOME}: {err}"))?;
    rustix::fs::chmod(HOME, home_mode)
        .map_err(|err| format!("could not set mode 0755 on {HOME}: {err}"))?;
    rustix::fs::chown(
        HOME,
        Some(rustix::fs::Uid::from_raw(GUEST_ID)),
        Some(rustix::fs::Gid::from_raw(GUEST_ID)),
    )
    .map_err(|err| {
        format!("could not chown {HOME} to the guest user ({GUEST_ID}:{GUEST_ID}): {err}")
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    pub(crate) fstype: String,
    pub(crate) writable: bool,
}

impl Root {
    pub(crate) fn is_session_overlay(&self) -> bool {
        self.fstype == "overlay" && self.writable
    }
}

pub(crate) fn root_filesystem(mounts: &str) -> Option<Root> {
    mounts.lines().find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let (_source, target, fstype, options) = (
            fields.next()?,
            fields.next()?,
            fields.next()?,
            fields.next()?,
        );
        (target == "/").then(|| Root {
            fstype: fstype.to_string(),
            // The kernel always writes `rw` or `ro` first in the option list.
            writable: options.split(',').next() == Some("rw"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything mounted from data after /proc, in order.
    fn mounted() -> Vec<Mount> {
        plan().into_iter().chain([alias()]).collect()
    }

    #[test]
    fn a_filesystem_is_mounted_before_anything_inside_it() {
        let targets: Vec<_> = std::iter::once(procfs().target)
            .chain(mounted().into_iter().map(|m| m.target))
            .collect();
        for (position, inner) in targets.iter().enumerate() {
            for outer in &targets[position + 1..] {
                assert!(
                    !inner
                        .strip_prefix(outer)
                        .is_some_and(|rest| rest.starts_with('/')),
                    "{inner} is mounted before {outer}, the filesystem it lies inside"
                );
            }
        }
    }

    #[test]
    fn nothing_is_mounted_twice_and_only_what_must_carries_devices_or_programs() {
        let mounted = mounted();
        let targets = |lacks: MountFlags| -> Vec<_> {
            let lacking = mounted.iter().filter(|m| !m.flags.contains(lacks));
            lacking.map(|m| m.target).collect()
        };
        assert_eq!(targets(MountFlags::NOSUID), [""; 0]);
        assert_eq!(targets(MountFlags::NODEV), ["/dev", "/dev/pts"]);
        let executable = ["/dev", "/dev/shm", "/run", "/tmp", ALIAS];
        assert_eq!(targets(MountFlags::NOEXEC), executable);

        let mut all: Vec<_> = mounted.iter().map(|m| m.target).collect();
        all.push(procfs().target);
        all.sort_unstable();
        let count = all.len();
        all.dedup();
        assert_eq!(all.len(), count, "{all:?}");
    }

    #[test]
    fn the_stage_and_the_alias_are_root_only_and_work_is_not() {
        use std::path::Path;
        for path in [STAGE, ALIAS] {
            assert_eq!(Path::new(path).parent(), Some(Path::new(PRIVATE)));
        }
        assert!(!Path::new(WORK).starts_with(PRIVATE));
    }

    #[test]
    fn only_an_overlay_root_is_a_sessions() {
        for (table, root) in [
            (
                "overlay / overlay rw,relatime,lowerdir=/lower,upperdir=/upper 0 0\n\
                 proc /proc proc rw,nosuid,nodev,noexec 0 0\n",
                Some(("overlay", true, true)),
            ),
            (
                "/dev/vda / ext4 ro,relatime 0 0\n",
                Some(("ext4", false, false)),
            ),
            (
                "/dev/vda / ext4 rw,relatime 0 0\n",
                Some(("ext4", true, false)),
            ),
            ("proc /proc proc rw 0 0\n", None),
        ] {
            let found = root_filesystem(table);
            let found = found.as_ref();
            let seen = found.map(|r| (&*r.fstype, r.writable, r.is_session_overlay()));
            assert_eq!(seen, root, "{table}");
        }
    }
}
