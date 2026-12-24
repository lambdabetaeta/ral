//! What the fleet channel carries between a worker and a frontend: a
//! [`Signal`] — a durable fact witnessed at append, an agent's birth, a
//! transient that never touches the log, or how far the log has come.  The
//! inbound dual is `post`.

use super::seam::Born;
use crate::record::{AgentId, Commit, Cursor, NonEmpty, Transient};

/// How far the run log is written, and how far certified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reach {
    pub written: Cursor,
    pub certified: Cursor,
}

impl Reach {
    /// The further of each.
    pub(crate) fn join(self, other: Self) -> Self {
        Self {
            written: self.written.max(other.written),
            certified: self.certified.max(other.certified),
        }
    }
}

/// The ordered presentation feed of one run.
#[allow(
    clippy::large_enum_variant,
    reason = "a commit travels whole on the channel without an extra allocation"
)]
pub enum Signal {
    /// The attached participants of one line, in publication order.
    Commit(NonEmpty<Commit>),
    /// An agent's birth, queued before its attachment.
    Born(AgentId, Born),
    /// A live-only delta — a token, a state, a terminal fault — with no
    /// durable form and no sequence number of its own.
    Transient(AgentId, Transient),
    /// The log has grown by a line that no attached agent is shown, or has
    /// been certified further.
    Log(Reach),
}

/// Prefix of the [`crate::record::Forensic::Error`] a recovered worker panic
/// records, so a sink can tell one from a clean completion without matching
/// free text.
pub(crate) const WORKER_PANIC_PREFIX: &str = "worker panicked: ";
