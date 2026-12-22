//! The consuming end of the bus: the [`Sink`] presentation surface.

use super::Born;
#[cfg(test)]
use super::BusReceiver;
use super::Signal;
use crate::record::{AgentId, Commit, Record, Recorded, Transient};

/// A frontend fold over records and live signals.
pub trait Sink {
    /// One committed line, stepped record by record unless the frontend batches it.
    fn commit(&mut self, id: AgentId, commit: &Commit) {
        for rec in commit.records() {
            self.fact(id, rec);
        }
    }

    /// One record of a commit, witnessed so a fold can use its locus.
    fn fact(&mut self, _id: AgentId, _rec: &Recorded<Record>) {}

    /// An agent's birth, ahead of anything it sends.
    fn born(&mut self, _id: AgentId, _born: &Born) {}

    /// A [`Transient`] delta reaching the sink live — no durable form and no
    /// sequence number, so only a frontend folding over `Transient` directly
    /// has a use for one.
    fn transient(&mut self, _id: AgentId, _t: &Transient) {}

    /// A stable-storage watermark for the run.
    fn synced(&mut self, _through: u64) {}

    /// Route one signal to its handler.
    fn accept(&mut self, sig: Signal) {
        match sig {
            Signal::Commit(commits) => commits
                .iter()
                .for_each(|commit| self.commit(commit.agent(), commit)),
            Signal::Synced { through } => self.synced(through),
            Signal::Born(id, born) => self.born(id, &born),
            Signal::Transient(id, t) => self.transient(id, &t),
        }
    }
}

/// Every [`Record`] a test's own channel has buffered, so a test asserts what
/// a producer actually recorded.
#[cfg(test)]
pub(crate) fn drain_records(rx: &BusReceiver) -> Vec<Record> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|sig| match sig {
            Signal::Commit(commits) => Some(commits),
            Signal::Born(..) | Signal::Transient(..) | Signal::Synced { .. } => None,
        })
        .flatten()
        .flat_map(Commit::into_records)
        .map(Recorded::into_value)
        .collect()
}

/// The message of a recovered panic payload, for either string shape.
pub(crate) fn panic_msg(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&'static str>().map(|s| (*s).into()))
        .unwrap_or_else(|| "non-string payload".into())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
