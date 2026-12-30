//! The apps and their managed run directories.

mod scratch;
mod slug;

#[cfg(target_os = "linux")]
pub(crate) use scratch::SharedScratch;
pub(crate) use scratch::{BINDING, CheckedScratch, random_stem, sweep_dead, valid_stem};
pub use scratch::{SCRATCH_VAR, Scratch};
pub(crate) use slug::project_slug;

use crate::file_lock::FileLock;
use ral_core::own::{Entry, OwnDir, OwnError};
use ral_core::path::{Kind, XdgKind, app_dir, file_name, shown, spelled_parent};
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const RUN_LOCK: &str = "run.lock";
/// The name of a config file, exarch's own and a project's.
pub(crate) const CONFIG_FILE: &str = "config.ral";
/// The folder of an app's sockets, in its state directory.
pub(crate) const WINDOWS: &str = "windows";
/// The folder of an app's virtual machines, in its state directory.
pub(crate) const MACHINES: &str = "machines";

/// The one published record of a run.
pub const RECORD: &str = "record.jsonl";

/// The board's file, beside [`RECORD`].
pub(crate) const BOARD: &str = "board.sqlite";
/// Log of engine links and consoles in the run directory.
pub(crate) const ENGINE_LOG: &str = "engine.log";
/// The folder, in the run directory, of the files given to the user.
pub(crate) const FILES: &str = "files";
/// Stderr log in the run directory or attached window's cache.
pub(crate) const STDERR_LOG: &str = "stderr.log";
/// Console log for a served exarchate's stdout.
pub(crate) const STDOUT_LOG: &str = "stdout.log";

/// How long an exarch that is ending has to let its run's lock go.
const MOMENT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// A running launcher's advisory lock. It says nothing about its surviving tools.
pub(crate) struct RunLock {
    _lock: FileLock,
}

impl RunLock {
    /// Take a new run's lock without waiting, creating the lock if absent.
    ///
    /// # Errors
    /// `WouldBlock` while another exarch holds it, or a file error.
    pub(crate) fn try_acquire(run: &OwnDir) -> io::Result<Self> {
        Self::acquire(run, run.open_write(RUN_LOCK)?)
    }

    /// As [`Self::by`], but at once.
    #[cfg(test)]
    pub(crate) fn try_existing(run: &OwnDir) -> io::Result<Self> {
        Self::acquire(run, run.open_update(RUN_LOCK)?)
    }

    /// By when an exarch that is ending now has let its lock go. A command takes this once and
    /// passes it on, so that however often it waits for locks, it waits one moment in all.
    pub(crate) fn deadline() -> Instant {
        Instant::now() + MOMENT
    }

    /// Lock an existing run without creating its lock file; its holder has until `deadline` to
    /// let go.
    pub(crate) fn by(run: &OwnDir, deadline: Instant) -> io::Result<Self> {
        let lock = run.open_update(RUN_LOCK)?;
        let left = deadline.saturating_duration_since(Instant::now());
        Self::taken(run, FileLock::within(left, lock))
    }

    fn acquire(run: &OwnDir, lock: File) -> io::Result<Self> {
        Self::taken(run, FileLock::attempt(lock))
    }

    fn taken(run: &OwnDir, lock: Result<FileLock, TryLockError>) -> io::Result<Self> {
        match lock {
            Ok(lock) => Ok(Self { _lock: lock }),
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
pub struct App {
    name: &'static str,
    /// Its global config file, in its folder under the config home.
    pub(crate) config_file: &'static str,
}

/// Exarch's own directories.
pub const EXARCH: App = App {
    name: "exarch",
    config_file: CONFIG_FILE,
};
/// Synod's directories.
pub const SYNOD: App = App {
    name: "synod",
    config_file: "providers.ral",
};
/// Applications sharing the run format and requiring credential isolation.
pub const APPS: &[App] = &[EXARCH, SYNOD];

impl App {
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// The configured name of the application's directory under an XDG base.
    #[must_use]
    pub fn xdg_dir(self, kind: XdgKind) -> Option<PathBuf> {
        app_dir(kind, self.name)
    }

    /// Hold the application's directory under an XDG base, creating it if absent.
    ///
    /// # Errors
    /// [`OwnDir::xdg_synced`]'s.
    pub fn own(self, kind: XdgKind) -> Result<OwnDir, OwnError> {
        OwnDir::xdg_synced(self.name, kind)
    }

    /// Hold the project directory for `cwd`, creating it if absent.
    ///
    /// # Errors
    /// The walk's, the make's, or a directory sync's.
    pub fn project(self, cwd: &Path) -> Result<OwnDir, OwnError> {
        let app = self.own(XdgKind::State)?;
        let project = app.make_dir(&project_slug(cwd))?;
        app.sync()?;
        Ok(project)
    }

    /// Hold the existing project directory for `cwd` without making or syncing it.
    ///
    /// # Errors
    /// The walk's.
    pub fn existing_project(self, cwd: &Path) -> Result<Option<OwnDir>, OwnError> {
        let Some(state) = OwnDir::xdg_existing(self.name, XdgKind::State)? else {
            return Ok(None);
        };
        match state.dir(&project_slug(cwd)) {
            Ok(project) => Ok(Some(project)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The project folder of the state that holds the run `name`.
    pub(crate) fn project_of_run(self, name: &str) -> Result<Option<OwnDir>, OwnError> {
        let Some(state) = OwnDir::xdg_existing(self.name, XdgKind::State)? else {
            return Ok(None);
        };
        let found = |entry: Entry| {
            let project = state.dir(&entry.name).ok()?;
            project.dir(name).is_ok().then_some(project)
        };
        Ok(state.list()?.into_iter().find_map(found))
    }

    /// Directory of the application's run sockets.
    pub(crate) fn windows_dir(self) -> Option<PathBuf> {
        self.xdg_dir(XdgKind::State)
            .map(|state| state.join(WINDOWS))
    }

    /// Hold the folder of the sockets, which this user alone may enter, creating it if absent.
    ///
    /// # Errors
    /// The walk's or the make's; a link in its place; or one that others may enter.
    pub(crate) fn windows(self) -> io::Result<OwnDir> {
        let state = self.own(XdgKind::State)?;
        state.secret_dir(WINDOWS).map_err(|why| match why.kind() {
            io::ErrorKind::PermissionDenied => io::Error::new(
                why.kind(),
                format!(
                    "{why}. Windows come to the exarchates through this folder, which must be \
                     yours alone: remove it, and it is made anew"
                ),
            ),
            _ => why.into(),
        })
    }

    /// Hold the folder of its virtual machines' disks and sockets, which this user alone may
    /// enter, creating it if absent.
    ///
    /// # Errors
    /// The walk's or the make's; a link in its place; or one that others may enter.
    pub fn machines(self) -> Result<OwnDir, OwnError> {
        self.own(XdgKind::State)?.secret_dir(MACHINES)
    }

    /// Create a run with a vacant name, sync the held project directory, and take the run's lock.
    /// Windows does not certify the directory entry across power loss.
    ///
    /// # Errors
    /// The project walk's, an exclusive make's, a directory sync's or the lock's.
    pub(crate) fn new_run(self, cwd: &Path) -> Result<(OwnDir, RunLock), String> {
        let make = || {
            let project = self.project(cwd)?;
            new_run_in(&project, now_secs(), std::process::id())
        };
        // Another that leaves without a log takes the project's empty folder with it.
        let run = make()
            .or_else(|e| match e.kind() {
                io::ErrorKind::NotFound => make(),
                _ => Err(e),
            })
            .map_err(|e| format!("could not make a log folder for this run: {e}"))?;
        let lock = RunLock::try_acquire(&run)
            .map_err(|e| format!("could not lock the log folder {run}: {e}"))?;
        Ok((run, lock))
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

pub(crate) fn parse_run_name(name: &str) -> Option<(u64, u32, u64)> {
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
                "{} is not an exarchate's folder, or its {RECORD}, directly under an Exarch or Synod project's state",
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
mod tests {
    use super::*;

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
        RunLock::try_existing(&run).unwrap();
    }
}
