//! Folder maintenance freezes the engines and may stop the detached commands.
//! The freeze and kill waits are bounded; `syncfs`, `umount2` and the holder scan are not.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use guest_abi::layout::EXEC_CGROUP;

use crate::engine::ENGINE_CGROUP;

/// Well under the engines' 25 s liveness deadline. Checked once, after the frozen `syncfs` and
/// before `umount2`: that flush, the unmount and the holder scan may overrun it.
pub(crate) const FROZEN_BUDGET: Duration = Duration::from_secs(10);
const FREEZE_PATIENCE: Duration = Duration::from_secs(2);
const KILL_PATIENCE: Duration = Duration::from_secs(5);
pub(crate) const PULSE: Duration = Duration::from_millis(50);

const _: () = assert!(
    FREEZE_PATIENCE.as_millis() + KILL_PATIENCE.as_millis() < FROZEN_BUDGET.as_millis(),
    "the frozen window's own waits must leave room for the flush and the unmount"
);

/// Only while the fleet is open, under its lock: halt's thaw then cannot be overtaken.
pub(crate) fn freeze() -> io::Result<()> {
    fs::write(format!("{ENGINE_CGROUP}/cgroup.freeze"), "1")
}

pub(crate) fn thaw() -> Result<(), String> {
    let path = format!("{ENGINE_CGROUP}/cgroup.freeze");
    fs::write(&path, "0").map_err(|err| {
        format!("could not thaw the engines through `{path}`: {err}; they may stay frozen")
    })
}

pub(crate) fn await_frozen() -> Result<(), String> {
    if settle(ENGINE_CGROUP, "frozen 1", FREEZE_PATIENCE)? {
        Ok(())
    } else {
        Err(format!(
            "the engines did not freeze within {} s",
            FREEZE_PATIENCE.as_secs()
        ))
    }
}

/// Every detached command stops, whether or not it holds the folder.
pub(crate) fn stop_survivors() -> Result<(), String> {
    let kill = format!("{EXEC_CGROUP}/cgroup.kill");
    fs::write(&kill, "1")
        .map_err(|err| format!("could not stop the detached commands through `{kill}`: {err}"))?;
    if settle(EXEC_CGROUP, "populated 0", KILL_PATIENCE)? {
        Ok(())
    } else {
        Err(format!(
            "detached commands still ran {} s after being killed through `{kill}`: pids {}",
            KILL_PATIENCE.as_secs(),
            survivors()?
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

/// The processes anywhere under `ral-exec`: kept and detached commands alike.
pub(crate) fn survivors() -> Result<Vec<u32>, String> {
    members(Path::new(EXEC_CGROUP))
        .map_err(|err| format!("could not list the commands under `{EXEC_CGROUP}`: {err}"))
}

pub(crate) fn engines() -> Result<Vec<u32>, String> {
    members(Path::new(ENGINE_CGROUP))
        .map_err(|err| format!("could not list the engines in `{ENGINE_CGROUP}`: {err}"))
}

/// Whether `cgroup.events` shows `line` within `patience`.
fn settle(cgroup: &str, line: &str, patience: Duration) -> Result<bool, String> {
    let path = format!("{cgroup}/cgroup.events");
    let deadline = Instant::now() + patience;
    loop {
        let events =
            fs::read_to_string(&path).map_err(|err| format!("could not read `{path}`: {err}"))?;
        if events.lines().any(|event| event == line) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(PULSE);
    }
}

/// A nested cgroup removed meanwhile has no members.
fn members(cgroup: &Path) -> io::Result<Vec<u32>> {
    let mut pids: Vec<u32> = fs::read_to_string(cgroup.join("cgroup.procs"))?
        .lines()
        .filter_map(|line| line.parse().ok())
        .collect();
    for child in fs::read_dir(cgroup)? {
        let child = child?;
        if child.file_type()?.is_dir() {
            match members(&child.path()) {
                Ok(nested) => pids.extend(nested),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
    }
    Ok(pids)
}
