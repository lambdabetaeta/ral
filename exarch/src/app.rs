//! The apps and their managed run directories.

mod scratch;
mod slug;

pub(crate) use scratch::{CheckedScratch, guest_scratch_env};
pub use scratch::{SCRATCH_VAR, Scratch};

use ral_core::own::{Entry, OwnDir, OwnError};
use ral_core::path::{Kind, XdgKind, app_dir, file_name, shown, spelled_parent};
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const RUN_LOCK: &str = "run.lock";

/// The one published record of a run.
pub const RECORD: &str = "record.jsonl";

/// A running launcher's advisory lock. It says nothing about its surviving tools.
pub struct RunLock {
    _lock: File,
}

impl RunLock {
    /// Take a new run's lock without waiting, creating the lock if absent.
    ///
    /// # Errors
    /// `WouldBlock` while another exarch holds it, or a file error.
    pub fn try_acquire(run: &OwnDir) -> io::Result<Self> {
        Self::acquire(run, run.open_write(RUN_LOCK)?)
    }

    /// Lock an existing run without creating its lock file.
    pub(crate) fn try_existing(run: &OwnDir) -> io::Result<Self> {
        Self::acquire(run, run.open_update(RUN_LOCK)?)
    }

    fn acquire(run: &OwnDir, lock: File) -> io::Result<Self> {
        match lock.try_lock() {
            Ok(()) => Ok(Self { _lock: lock }),
            Err(TryLockError::WouldBlock) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("{run} is in use by another exarch"),
            )),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

/// The application that owns an XDG tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct App(&'static str);

/// Exarch's own directories.
pub const EXARCH: App = App::new("exarch");
/// Synod's directories.
pub const SYNOD: App = App::new("synod");
/// Applications sharing the run format and requiring credential isolation.
pub const APPS: &[App] = &[EXARCH, SYNOD];

impl App {
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        self.0
    }

    /// The configured name of the application's directory under an XDG base.
    #[must_use]
    pub fn xdg_dir(self, kind: XdgKind) -> Option<PathBuf> {
        app_dir(kind, self.0)
    }

    /// Hold the application's directory under an XDG base, creating it if absent.
    ///
    /// # Errors
    /// [`OwnDir::xdg_synced`]'s.
    pub fn own(self, kind: XdgKind) -> Result<OwnDir, OwnError> {
        OwnDir::xdg_synced(self.0, kind)
    }

    /// Hold the project directory for `cwd`, creating it if absent.
    ///
    /// # Errors
    /// The walk's, the make's, or a directory sync's.
    pub fn project(self, cwd: &Path) -> Result<OwnDir, OwnError> {
        let app = self.own(XdgKind::State)?;
        let project = app.make_dir(&slug::project_slug(cwd))?;
        app.sync()?;
        Ok(project)
    }

    /// Hold the existing project directory for `cwd` without making or syncing it.
    pub(crate) fn existing_project(self, cwd: &Path) -> Result<Option<OwnDir>, OwnError> {
        let Some(state) = OwnDir::xdg_existing(self.0, XdgKind::State)? else {
            return Ok(None);
        };
        match state.dir(&slug::project_slug(cwd)) {
            Ok(project) => Ok(Some(project)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Create a run with a vacant name, then sync the held project directory.
    /// Windows does not certify the directory entry across power loss.
    ///
    /// # Errors
    /// The project walk's, an exclusive make's, or a directory sync's.
    pub fn new_run(self, cwd: &Path) -> Result<OwnDir, OwnError> {
        new_run_in(&self.project(cwd)?, now_secs(), std::process::id())
    }
}

const STAMP_FORMAT: &str = "%Y-%m-%d-%H%M%S";
const STAMP_LEN: usize = "YYYY-MM-DD-HHMMSS".len();

fn civil_stamp(text: &str) -> Option<u64> {
    let seconds = jiff::civil::DateTime::strptime(STAMP_FORMAT, text)
        .ok()?
        .to_zoned(jiff::tz::TimeZone::UTC)
        .ok()?
        .timestamp()
        .as_second();
    u64::try_from(seconds).ok()
}

fn run_name(seconds: u64, pid: u32, suffix: u64) -> String {
    let stamp = i64::try_from(seconds)
        .ok()
        .and_then(|value| jiff::Timestamp::from_second(value).ok())
        .map_or_else(
            || seconds.to_string(),
            |stamp| stamp.strftime(STAMP_FORMAT).to_string(),
        );
    if suffix == 0 {
        format!("{stamp}-{pid}")
    } else {
        format!("{stamp}-{pid}-{suffix}")
    }
}

fn parse_run_name(name: &str) -> Option<(u64, u32, u64)> {
    let civil = name
        .split_at_checked(STAMP_LEN)
        .and_then(|(stamp, rest)| Some((civil_stamp(stamp)?, rest.strip_prefix('-')?)));
    let (seconds, rest) = civil.or_else(|| {
        let (seconds, rest) = name.split_once('-')?;
        Some((seconds.parse().ok()?, rest))
    })?;
    let (pid, suffix) = rest.split_once('-').map_or_else(
        || Some((rest.parse().ok()?, 0)),
        |(pid, suffix)| Some((pid.parse().ok()?, suffix.parse().ok()?)),
    )?;
    (run_name(seconds, pid, suffix) == name).then_some((seconds, pid, suffix))
}

fn new_run_in(project: &OwnDir, stamp: u64, pid: u32) -> Result<OwnDir, OwnError> {
    let mut suffix = 0u64;
    loop {
        match project.create_dir(&run_name(stamp, pid, suffix)) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                suffix = suffix.checked_add(1).ok_or(error)?;
            }
            result => {
                let run = result?;
                project.sync()?;
                return Ok(run);
            }
        }
    }
}

/// Run directory names, newest first. Publication and eligibility are checked under the lock.
pub(crate) fn resume_candidates(project: &OwnDir) -> Result<Vec<String>, OwnError> {
    let mut candidates = project
        .list()?
        .into_iter()
        .filter_map(|Entry { name, stat }| {
            if stat.kind != Kind::Dir {
                return None;
            }
            let (stamp, pid, suffix) = parse_run_name(&name)?;
            Some((stamp, stat.btime, pid, suffix, name))
        })
        .collect::<Vec<_>>();
    candidates.sort_unstable();
    Ok(candidates
        .into_iter()
        .rev()
        .map(|(.., name)| name)
        .collect())
}

/// A run held through its owning state and project directories.
pub(crate) struct ManagedRun {
    pub(crate) app: App,
    pub(crate) state: OwnDir,
    pub(crate) project: OwnDir,
    pub(crate) run: OwnDir,
}

impl ManagedRun {
    /// Read-only resolution of a user-supplied run directory or its record name.
    pub(crate) fn named(target: &Path) -> Result<Self, String> {
        let invalid = || {
            format!(
                "{} is not a run directory or {RECORD} directly under an Exarch or Synod project's state",
                shown(target)
            )
        };
        let dir = if file_name(target).is_some_and(|name| name == RECORD) {
            spelled_parent(target)
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| ".".as_ref())
        } else {
            target
        };
        if spelled_parent(dir)
            .and_then(file_name)
            .is_some_and(|name| name == "sessions")
        {
            return Err(format!(
                "{} is a legacy per-agent session path; this command takes <run> or <run>/{RECORD}",
                shown(target)
            ));
        }
        for &app in APPS {
            let Some(state) =
                OwnDir::xdg_existing(app.name(), XdgKind::State).map_err(|e| e.to_string())?
            else {
                continue;
            };
            let run = match state.within(dir) {
                Ok(run) => run,
                Err(OwnError::Outside { .. }) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let names = run
                .position()
                .relative_to(state.position())
                .ok_or_else(invalid)?;
            let [project_name, run_name] = names.as_slice() else {
                return Err(invalid());
            };
            let text = |name: &ral_core::path::EntryName| {
                ral_core::path::utf8(name.as_os_str().as_ref())
                    .map(str::to_owned)
                    .map_err(|e| e.to_string())
            };
            let project = state.dir(&text(project_name)?).map_err(|e| e.to_string())?;
            let held = project.dir(&text(run_name)?).map_err(|e| e.to_string())?;
            if !held.same_directory(&run) {
                return Err(format!("{run} changed while opening it; retry"));
            }
            return Ok(Self {
                app,
                state,
                project,
                run: held,
            });
        }
        Err(invalid())
    }
}

/// The current time in whole Unix seconds, or zero before the epoch.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().try_into().unwrap_or(u64::MAX))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Takes `run`'s released lock. A process another test forks shares its
    /// descriptor until it execs, and may so hold it a moment longer.
    pub(crate) fn relock(run: &OwnDir) -> RunLock {
        let free = || RunLock::try_existing(run).ok();
        ral_core::test_helper::eventually(std::time::Duration::from_secs(10), free)
            .expect("the lock was released")
    }

    /// As [`relock`], with what the run holds.
    pub(crate) fn rescan(run: &OwnDir) -> (RunLock, crate::record::recover::ValidatedTree) {
        let free = || crate::locked_scan(run).unwrap().ok();
        ral_core::test_helper::eventually(std::time::Duration::from_secs(10), free)
            .expect("the lock was released")
    }

    #[test]
    fn run_names_round_trip_and_sort_a_same_second_suffix_numerically() {
        let stamp = civil_stamp("2026-08-13-120000").unwrap();
        for suffix in [0, 1, 10] {
            let name = run_name(stamp, 42, suffix);
            assert_eq!(parse_run_name(&name), Some((stamp, 42, suffix)));
        }
        for bad in [
            "2026-08-13-120000-42-0",
            "2026-08-13-120000-42-01",
            "not-a-run",
        ] {
            assert!(parse_run_name(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn run_creation_never_reopens_a_name_and_discovery_does_not_inspect_records() {
        let project = OwnDir::for_test("run-names").unwrap();
        let stamp = civil_stamp("2026-08-13-120000").unwrap();
        let first = new_run_in(&project, stamp, 42).unwrap();
        let second = new_run_in(&project, stamp, 42).unwrap();
        assert!(!first.same_directory(&second));
        project.make_dir("not-a-run").unwrap();
        assert_eq!(
            resume_candidates(&project).unwrap(),
            ["2026-08-13-120000-42-1", "2026-08-13-120000-42",]
        );
    }

    #[test]
    fn existing_run_lock_never_creates_and_is_exclusive_until_released() {
        let run = OwnDir::for_test("run-lock").unwrap();
        let lock_error = || RunLock::try_existing(&run).err().unwrap().kind();
        assert_eq!(lock_error(), io::ErrorKind::NotFound);
        let first = RunLock::try_acquire(&run).unwrap();
        assert_eq!(lock_error(), io::ErrorKind::WouldBlock);
        drop(first);
        relock(&run);
    }
}
