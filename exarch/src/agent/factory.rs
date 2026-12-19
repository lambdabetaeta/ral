//! The engine-making and engine-reaping seam for wire locations. The agent
//! layer cannot depend on `vm_manager`, so `crate::vm` implements [`Factory`]
//! and [`Reaper`] over `Machine` and a test fake implements them over a
//! socketpair.

use std::fmt;

use crate::agent::EngineLost;
use crate::failure::LocationError;
use ral_core::protocol::channel::WireStream;

/// Certifies that one wire engine and every process in its session have ended.
pub trait Reaper: Send + Sync {
    /// # Errors
    /// Returns why retirement of the engine and its session could not be certified.
    fn reap(&self) -> Result<(), LocationError>;
}

/// A fresh, unattached engine wire paired with the [`Reaper`] that retires its session.
pub struct Dialled {
    pub stream: WireStream,
    pub reaper: Box<dyn Reaper>,
}

impl fmt::Debug for Dialled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dialled")
            .field("stream", &self.stream)
            .finish_non_exhaustive()
    }
}

/// Where a wire host gets engines: one connection to a fresh, unattached
/// engine per call, paired with its [`Reaper`]. A guest's is its machine; the
/// enquiries never learns which.
pub trait Factory: Send + Sync {
    /// # Errors
    /// Returns the typed location cause when no engine could be dialled or its prologue read.
    fn engine(&self) -> Result<Dialled, LocationError>;

    /// Hears an agent's engine loss, whether replaced or terminal.
    fn lost(&self, _lost: &EngineLost) {}
}
