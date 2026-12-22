//! What the fleet channel carries between a worker and a frontend: a
//! [`Signal`] — a durable fact witnessed at append, an agent's birth, or a
//! transient that never touches the log.  The inbound dual is `post`.

use super::seam::Born;
use crate::record::{AgentId, Commit, NonEmpty, Transient};

/// The ordered presentation feed of one run.
#[allow(
    clippy::large_enum_variant,
    reason = "a commit travels whole on the channel without an extra allocation"
)]
pub enum Signal {
    /// The attached participants of one line, in publication order.
    Commit(NonEmpty<Commit>),
    /// Every line of the run through this number has reached stable storage.
    Synced { through: u64 },
    /// An agent's birth, queued before its attachment.
    Born(AgentId, Born),
    /// A live-only delta — a token, a state, a terminal fault — with no
    /// durable form and no sequence number of its own.
    Transient(AgentId, Transient),
}

/// Prefix of the [`crate::record::Forensic::Error`] a recovered worker panic
/// records, so a sink can tell one from a clean completion without matching
/// free text.
pub(crate) const WORKER_PANIC_PREFIX: &str = "worker panicked: ";
