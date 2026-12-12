//! Folder maintenance freezes the engines and may stop every command under
//! `ral-exec`: detached ones, sessions' remnants, and those frozen sessions run.
//! The freeze and kill waits are bounded; `syncfs`, `umount2` and the holder scan are not.

use std::fs;
use std::io;
use std::time::Duration;

use guest_abi::layout::EXEC_CGROUP;

use crate::cgroup::Cgroup;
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
    if Cgroup::open(ENGINE_CGROUP)?.settle("frozen 1", FREEZE_PATIENCE, || Ok(()))? {
        Ok(())
    } else {
        Err(format!(
            "the engines did not freeze within {} s",
            FREEZE_PATIENCE.as_secs()
        ))
    }
}

/// Every command under `ral-exec` stops, whether or not it holds the folder.
pub(crate) fn stop_survivors() -> Result<(), String> {
    Cgroup::open(EXEC_CGROUP)?
        .empty(KILL_PATIENCE)
        .map_err(|why| format!("could not stop the commands under `ral-exec`: {why}"))
}

/// The processes anywhere under `ral-exec`.
pub(crate) fn survivors() -> Result<Vec<u32>, String> {
    Cgroup::open(EXEC_CGROUP)?.members()
}

pub(crate) fn engines() -> Result<Vec<u32>, String> {
    Cgroup::open(ENGINE_CGROUP)?.members()
}
