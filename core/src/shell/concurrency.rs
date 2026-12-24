//! Worker startup, observation, cancellation and result claims.

mod birth;
mod compacting;
mod group;
mod handle;
mod join;
mod registry;
mod surface;

pub(crate) use birth::{Birth, exit_worker_group, gathered, spawn_child};
pub(crate) use group::{WorkerGroupGuard, WorkerGroupOwner, WorkerParent};
pub use handle::{Handle, HandleInner};
pub(crate) use handle::{Sample, pins_live_work};
pub(crate) use join::{await_handle, first_settled, race};
pub(crate) use registry::WorkerRegistryHandle;
pub use registry::{DoneEvent, Owner, ReapCause, ReapNotice, WatchEvent, WorkerEntry};

#[cfg(test)]
pub(crate) use birth::convert_own_stop;
#[cfg(test)]
pub(crate) use handle::idle_handle;
#[cfg(test)]
pub(crate) use join::first_ready;

use crate::error::Error;
use crate::fact::InvalidCause;
use crate::shell::runtime::{Settled, Value};

/// A nonempty, single-line worker title, watch label or detached process description.
pub(crate) fn legible_title<'a>(arg: &'a Value, verb: &str) -> Settled<&'a str> {
    let title = arg.as_str(verb)?.trim();
    if title.is_empty() {
        return Err(Error::invalid(verb, InvalidCause::Empty).into());
    }
    if title.contains('\n') {
        return Err(
            Error::invalid(verb, InvalidCause::Multiline(title.lines().count().into())).into(),
        );
    }
    Ok(title)
}
