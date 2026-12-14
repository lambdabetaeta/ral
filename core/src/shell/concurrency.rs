//! Workers, from birth to claim: [`spawn_child`] births one, filing its
//! [`HandleInner`] with its owner's brood and the session's registry, and the
//! claims in `join` observe it, stop it and take its result.  The machine
//! hands `spawn_child` the body it evaluates; nothing here imports the machine
//! or the builtins.
//!
//! - `handle`: the handle, its lifecycle cell and its one completion permit.
//! - `brood`: where a birth hangs and who answers for it: a gather's or a
//!   worker's children, joined at its exit.
//! - `registry`: the session's directory of workers, and the records the host
//!   hears of them.
//! - `birth`: the one path `spawn` and `watch` share, and the exit rule a
//!   gather and a worker's base share.
//! - `join`: how a handle's result is claimed, raced and replayed.
//! - `compacting` and `surface`: the registry's and brood's list, and the
//!   events a worker emits while no run listens.

mod birth;
mod brood;
mod compacting;
mod handle;
mod join;
mod registry;
mod surface;

pub(crate) use birth::{Birth, exit_brood, spawn_child};
pub(crate) use brood::{BroodGuard, BroodOwner, Cradle};
pub use handle::{Handle, HandleInner};
pub(crate) use handle::{Sample, pins_live_work};
pub(crate) use join::{await_handle, first_settled, outlive, race};
pub(crate) use registry::Roster;
pub use registry::{DoneEvent, Owner, ReapCause, ReapNotice, WatchEvent, WorkerEntry};

#[cfg(test)]
pub(crate) use birth::convert_own_stop;
#[cfg(test)]
pub(crate) use handle::idle_handle;
#[cfg(test)]
pub(crate) use join::first_ready;

use crate::fact::{InvalidCause, Multiline};
use crate::ir::ValClos;
use crate::shell::runtime::{Settled, invalid};

/// A worker's title or a detached process's description: non-empty and one
/// line, since it is all a person reading a listing or a `ps` has to go on.
pub(crate) fn legible_title(arg: &ValClos, verb: &str) -> Settled<String> {
    let title = arg.as_str(verb)?.trim();
    if title.is_empty() {
        return Err(invalid(verb, InvalidCause::Empty).into());
    }
    if title.contains('\n') {
        return Err(invalid(
            verb,
            InvalidCause::Multiline(Multiline {
                lines: title.lines().count().into(),
            }),
        )
        .into());
    }
    Ok(title.to_string())
}
