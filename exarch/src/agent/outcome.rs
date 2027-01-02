//! How one deliberation ends: the vocabulary [`Agent::deliberate`] answers
//! in, and [`main_loop`](super::main_loop) and [`nudge`](super::nudge) read.
//!
//! [`Agent::deliberate`]: super::Agent::deliberate

use crate::exarchate::Uncommitted;
use crate::failure::ContextFailure;
use crate::provider::ProviderError;
use crate::record::Unavailable;
use genai::chat::StopReason;
use ral_core::carrier::Disconnect;
use ral_core::data::FOValue;

/// [`Self::Empty`] and [`Self::Stopped`] become nudges, [`Self::Cancelled`]
/// does not.
#[derive(Debug)]
pub enum Outcome {
    /// The model spoke and called no tool.
    Complete,
    /// A returning agent called `reply`: the value is deposited on its agent
    /// for its consumer to read.  Distinct from [`Self::Complete`] so the
    /// nudge layer never re-nudges an agent that already answered.
    Replied,
    /// A post of the turn answered the request in hand: its value, or else its text.
    Answered(FOValue),
    Empty,
    /// None of the model's calls could run, once too often.
    Unrun,
    Stopped {
        reason: StopReason,
    },
    Cancelled,
}

/// Why a deliberation ended short of an [`Outcome`].
#[derive(Debug)]
pub enum Fault {
    /// The provider's own failure, which the attend loop records and may
    /// nudge over.
    Provider(ProviderError),
    /// The engine is gone, and the loop around this one ends too; or none could be made for an
    /// agent without one, and the next message tries again.
    Disconnected(Disconnect),
    /// The session log refused a mutation as written; the session is usable.
    Refused(ContextFailure),
    /// Recording failed: the session has ended.
    Unavailable(Unavailable),
    /// A host-side panic: transport, surface decode, render.  An eval-side
    /// panic is caught at `Shell::run`, which rolls the dynamic state back,
    /// so it never unwinds this far.
    Panicked(String),
}

impl From<ProviderError> for Fault {
    fn from(error: ProviderError) -> Self {
        Self::Provider(error)
    }
}

impl From<Disconnect> for Fault {
    fn from(disconnected: Disconnect) -> Self {
        Self::Disconnected(disconnected)
    }
}

impl From<Unavailable> for Fault {
    fn from(failure: Unavailable) -> Self {
        Self::Unavailable(failure)
    }
}

impl From<Uncommitted> for Fault {
    fn from(uncommitted: Uncommitted) -> Self {
        match uncommitted {
            Uncommitted::Refused(why) => Self::Refused(why),
            Uncommitted::Unavailable(failure) => Self::Unavailable(failure),
        }
    }
}
