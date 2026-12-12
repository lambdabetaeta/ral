//! Init's cgroups: each is held by its directory's descriptor and named by its path.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use guest_abi::layout::EXEC_CONTROLLERS;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, mkdir, open, openat, rmdir, unlinkat};

use crate::maintenance::PULSE;

pub(crate) struct Cgroup {
    dir: OwnedFd,
    path: String,
}

impl Cgroup {
    pub(crate) fn open(path: &str) -> Result<Self, String> {
        let dir = open(path, directory(), Mode::empty())
            .map_err(|err| format!("could not open the cgroup `{path}`: {err}"))?;
        Ok(Self {
            dir,
            path: path.to_owned(),
        })
    }

    /// A new cgroup whose children get [`EXEC_CONTROLLERS`]; a failure removes it again.
    pub(crate) fn make(path: &str) -> Result<Self, String> {
        mkdir(path, Mode::from_raw_mode(0o755))
            .map_err(|err| format!("could not create the cgroup `{path}`: {err}"))?;
        Self::open(path)
            .and_then(|cgroup| cgroup.delegate().map(|()| cgroup))
            .map_err(|why| match rmdir(path) {
                Ok(()) => why,
                Err(err) => format!(
                    "{why}; removing it failed too ({err}), so it stays until the machine halts"
                ),
            })
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Enables [`EXEC_CONTROLLERS`] below this cgroup, so no command there runs uncapped.
    pub(crate) fn delegate(&self) -> Result<(), String> {
        self.write("cgroup.subtree_control", EXEC_CONTROLLERS)
            .map_err(|err| {
                format!(
                    "could not enable {EXEC_CONTROLLERS} for the cgroups below `{}`, so commands \
                     there could not be capped: {err}",
                    self.path
                )
            })
    }

    /// Kills every process inside, at any depth.
    pub(crate) fn kill(&self) -> Result<(), String> {
        self.write("cgroup.kill", "1").map_err(|err| {
            format!(
                "could not kill the processes in `{}` through its `cgroup.kill`: {err}",
                self.path
            )
        })
    }

    /// Whether `cgroup.events` shows `event` within `patience`; `nudge` follows each reading without it.
    pub(crate) fn settle(
        &self,
        event: &str,
        patience: Duration,
        mut nudge: impl FnMut() -> Result<(), String>,
    ) -> Result<bool, String> {
        let deadline = Instant::now() + patience;
        loop {
            let events = self
                .read("cgroup.events")
                .map_err(|err| format!("could not read `{}/cgroup.events`: {err}", self.path))?;
            if events.lines().any(|line| line == event) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            nudge()?;
            std::thread::sleep(PULSE);
        }
    }

    /// Kills until `cgroup.events` reads `populated 0`.
    /// Each populated reading kills again: a process may join after a kill.
    pub(crate) fn empty(&self, patience: Duration) -> Result<(), String> {
        self.kill()?;
        if self.settle("populated 0", patience, || self.kill())? {
            Ok(())
        } else {
            Err(format!(
                "`{}` was still populated {:.1} s after it was killed: {}",
                self.path,
                patience.as_secs_f64(),
                self.remaining()
            ))
        }
    }

    /// Empties this cgroup, then removes every cgroup below it and itself.
    pub(crate) fn finish(self, patience: Duration) -> Result<(), String> {
        self.empty(patience)?;
        self.clear()
            .and_then(|()| {
                rmdir(self.path.as_str())
                    .map_err(|err| format!("could not remove `{}`: {err}", self.path))
            })
            .map_err(|why| format!("{why}; {}", self.remaining()))
    }

    /// Every process inside, at any depth.
    pub(crate) fn members(&self) -> Result<Vec<u32>, String> {
        self.procs()
            .map_err(|err| format!("could not list the processes in `{}`: {err}", self.path))
    }

    /// A cgroup removed meanwhile has no members.
    fn procs(&self) -> io::Result<Vec<u32>> {
        let mut pids: Vec<u32> = self
            .read("cgroup.procs")?
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect();
        for name in self.children()? {
            match self.child(&name).and_then(|child| child.procs()) {
                Ok(nested) => pids.extend(nested),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(pids)
    }

    fn remaining(&self) -> String {
        match self.members() {
            Ok(pids) if pids.is_empty() => "no process remains".to_owned(),
            Ok(pids) => format!(
                "pids {} remain",
                pids.iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Err(why) => why,
        }
    }

    /// Removes every cgroup below this one, deepest first.
    fn clear(&self) -> Result<(), String> {
        let shown = |name: &CStr| format!("{}/{}", self.path, name.to_string_lossy());
        let children = self
            .children()
            .map_err(|err| format!("could not list the cgroups in `{}`: {err}", self.path))?;
        for name in children {
            self.child(&name)
                .map_err(|err| format!("could not open the cgroup `{}`: {err}", shown(&name)))?
                .clear()?;
            unlinkat(&self.dir, name.as_c_str(), AtFlags::REMOVEDIR)
                .map_err(|err| format!("could not remove `{}`: {err}", shown(&name)))?;
        }
        Ok(())
    }

    fn children(&self) -> io::Result<Vec<CString>> {
        Dir::read_from(&self.dir)?
            .filter_map(|entry| match entry {
                Ok(entry) => (entry.file_type() == FileType::Directory
                    && !matches!(entry.file_name().to_bytes(), b"." | b".."))
                .then(|| Ok(entry.file_name().to_owned())),
                Err(err) => Some(Err(err.into())),
            })
            .collect()
    }

    fn child(&self, name: &CStr) -> io::Result<Self> {
        Ok(Self {
            dir: openat(&self.dir, name, directory(), Mode::empty())?,
            path: format!("{}/{}", self.path, name.to_string_lossy()),
        })
    }

    fn read(&self, file: &str) -> io::Result<String> {
        let mut text = String::new();
        File::from(openat(
            &self.dir,
            file,
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
        .read_to_string(&mut text)?;
        Ok(text)
    }

    fn write(&self, file: &str, value: &str) -> io::Result<()> {
        File::from(openat(
            &self.dir,
            file,
            OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
        .write_all(value.as_bytes())
    }
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC
}

#[cfg(test)]
pub(crate) mod tests {
    //! Init's helper over plain directories, which stand in for cgroups: a
    //! regular file stands in for a control file the test sets or reads back.
    //! Root cases opt in through `RAL_TEST_CGROUP_ROOT`.

    use super::*;
    use std::path::{Path, PathBuf};

    /// A tree under `RAL_TEST_CGROUP_ROOT`, an empty delegated cgroup2
    /// directory, standing in for `ral-exec`; finished on drop.
    pub(crate) struct Delegated(String);

    impl Delegated {
        /// `None`, saying so, when the run has not opted in.
        pub(crate) fn open(test: &str) -> Option<Self> {
            let Some(root) = std::env::var_os("RAL_TEST_CGROUP_ROOT") else {
                eprintln!(
                    "skipping a delegated cgroup regression: set RAL_TEST_CGROUP_ROOT to an \
                     empty delegated cgroup2 directory and run as root"
                );
                return None;
            };
            assert!(
                rustix::process::geteuid().is_root(),
                "RAL_TEST_CGROUP_ROOT is set, so run as root"
            );
            let root = root.into_string().expect("a UTF-8 cgroup root");
            put(
                Path::new(&format!("{root}/cgroup.subtree_control")),
                EXEC_CONTROLLERS,
            );
            let path = format!("{root}/ral-guest-test-{}-{test}", std::process::id());
            Cgroup::make(&path).unwrap_or_else(|why| panic!("{why}"));
            Some(Self(path))
        }

        pub(crate) fn path(&self) -> &str {
            &self.0
        }
    }

    impl Drop for Delegated {
        fn drop(&mut self) {
            if let Err(why) =
                Cgroup::open(&self.0).and_then(|tree| tree.finish(Duration::from_secs(2)))
            {
                eprintln!("{why}");
            }
        }
    }

    /// A fresh directory under the temp dir, removed with all inside on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(test: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("ral-guest-{}-{test}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn shown(&self) -> &str {
            self.0.to_str().expect("a UTF-8 temp dir")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn put(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_missing_cgroup_is_named_when_it_cannot_be_opened() {
        let scratch = Scratch::new("open");
        let missing = format!("{}/missing", scratch.shown());
        let why = Cgroup::open(&missing).err().expect("nothing to open");
        assert!(
            why.starts_with(&format!("could not open the cgroup `{missing}`: ")),
            "{why}"
        );
    }

    /// A directory that cannot take the controllers is no cgroup init may
    /// run commands in: it goes again.
    #[test]
    fn a_made_cgroup_that_cannot_delegate_is_removed() {
        let scratch = Scratch::new("make");
        let path = format!("{}/session-0", scratch.shown());
        let why = Cgroup::make(&path)
            .err()
            .expect("a plain directory has no subtree_control");
        assert!(
            why.starts_with(&format!(
                "could not enable {EXEC_CONTROLLERS} for the cgroups below `{path}`"
            )),
            "{why}"
        );
        assert!(!Path::new(&path).exists());
    }

    #[test]
    fn a_kill_that_cannot_write_names_its_cgroup() {
        let scratch = Scratch::new("kill");
        let why = Cgroup::open(scratch.shown())
            .and_then(|cgroup| cgroup.kill())
            .expect_err("a plain directory has no cgroup.kill");
        assert!(
            why.starts_with(&format!(
                "could not kill the processes in `{}` through its `cgroup.kill`: ",
                scratch.shown()
            )),
            "{why}"
        );
    }

    /// The nudge follows each reading that lacks the event, never one that
    /// has it; out of patience, the answer is no.
    #[test]
    fn settling_nudges_between_readings_until_the_event() {
        let scratch = Scratch::new("settle");
        let events = scratch.0.join("cgroup.events");
        put(&events, "populated 1\n");
        let cgroup = Cgroup::open(scratch.shown()).unwrap();
        assert_eq!(
            cgroup.settle("populated 0", Duration::ZERO, || unreachable!(
                "no patience"
            )),
            Ok(false)
        );
        let mut nudges = 0;
        let settled = cgroup.settle("populated 0", Duration::from_secs(10), || {
            nudges += 1;
            put(&events, "populated 0\n");
            Ok(())
        });
        assert_eq!((settled, nudges), (Ok(true), 1));
    }

    /// Emptying kills first, and names whoever remains at any depth.
    #[test]
    fn emptying_reports_every_process_left_at_any_depth() {
        let scratch = Scratch::new("empty");
        put(&scratch.0.join("cgroup.kill"), "");
        put(&scratch.0.join("cgroup.events"), "populated 1\n");
        put(&scratch.0.join("cgroup.procs"), "7\n");
        let leaf = scratch.0.join("exec-0");
        std::fs::create_dir(&leaf).unwrap();
        put(&leaf.join("cgroup.procs"), "8\n");
        let why = Cgroup::open(scratch.shown())
            .unwrap()
            .empty(Duration::ZERO)
            .expect_err("never emptied");
        assert_eq!(
            why,
            format!(
                "`{}` was still populated 0.0 s after it was killed: pids 7, 8 remain",
                scratch.shown()
            )
        );
        assert_eq!(
            std::fs::read_to_string(scratch.0.join("cgroup.kill")).unwrap(),
            "1"
        );
    }

    /// Finishing removes every cgroup below, deepest first, before the
    /// cgroup itself; a stand-in's files fail that last removal.
    #[test]
    fn finishing_removes_the_cgroups_below_deepest_first() {
        let scratch = Scratch::new("finish");
        let session = scratch.0.join("session-0");
        std::fs::create_dir_all(session.join("exec-0/nested")).unwrap();
        std::fs::create_dir(session.join("exec-1")).unwrap();
        put(&session.join("cgroup.kill"), "");
        put(&session.join("cgroup.events"), "populated 0\n");
        put(&session.join("cgroup.procs"), "");
        let shown = session.to_str().unwrap().to_owned();
        let why = Cgroup::open(&shown)
            .unwrap()
            .finish(Duration::ZERO)
            .expect_err("a plain directory keeps its files");
        assert!(
            why.starts_with(&format!("could not remove `{shown}`: ")),
            "{why}"
        );
        assert!(why.ends_with("; no process remains"), "{why}");
        assert!(!session.join("exec-0").exists() && !session.join("exec-1").exists());
    }
}
