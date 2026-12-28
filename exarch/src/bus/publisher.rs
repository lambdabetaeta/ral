//! The fleet owns one publisher and hands its feed to the host.

use super::channel::{BusReceiver, BusSender, WeakSender, channel};
use super::live::Live;
use super::signal::{LogCursors, Signal};
use crate::provider::Usage;
use crate::record::{AgentId, Commit, NonEmpty, Transient};
use std::sync::Arc;

pub(crate) struct Publisher {
    tx: WeakSender,
    /// Independent of the feed's attachment and retention.
    live: Live,
}

impl Publisher {
    fn send(&self, sig: Signal) {
        drop(self.tx.send_signal(sig));
    }

    pub(super) fn born(&self, id: AgentId, parent: Option<AgentId>) {
        self.live.born(id, parent.is_none());
        self.send(Signal::Born(id, parent));
    }

    pub(super) fn commit(&self, commits: NonEmpty<Commit>) {
        self.send(Signal::Commit(commits));
    }

    pub(super) fn log(&self, reach: LogCursors) {
        self.send(Signal::Log(reach));
    }

    pub(crate) fn transient(&self, id: AgentId, t: Transient) {
        self.live.hear(id, t.clone());
        self.send(Signal::Transient(id, t));
    }

    pub(crate) fn add_usage(&self, usage: Usage) {
        self.live.add_usage(usage);
    }

    pub(super) fn live(&self) -> &Live {
        &self.live
    }

    #[cfg(test)]
    pub(crate) fn usage(&self) -> Usage {
        self.live.look(|state| state.usage)
    }
}

/// Dropping delivery never drops the usage accumulator.
pub(crate) struct FleetBus {
    _tx: BusSender,
    rx: BusReceiver,
}

impl FleetBus {
    pub(crate) fn session() -> (Arc<Publisher>, Self) {
        let (tx, rx) = channel();
        let publisher = Arc::new(Publisher {
            tx: tx.downgrade(),
            live: Live::default(),
        });
        (publisher, Self { _tx: tx, rx })
    }

    pub(crate) fn rx(&self) -> &BusReceiver {
        &self.rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_survives_feed_closure() {
        let (publisher, feed) = FleetBus::session();
        let paid = Usage {
            input: 100,
            output: 20,
            cache_creation: Some(3),
            cache_read: Some(7),
            dollars: 0.0364,
            ..Usage::default()
        };
        let subscription = Usage {
            input: 50,
            output: 10,
            unmetered: true,
            ..Usage::default()
        };
        publisher.add_usage(paid);
        publisher.transient(AgentId::new(0), Transient::Boundary);
        assert!(matches!(
            feed.rx().try_recv(),
            Ok(Signal::Transient(_, Transient::Boundary))
        ));
        drop(feed);
        publisher.add_usage(subscription);
        publisher.add_usage(Usage::unreported(false));
        let live = publisher.usage();
        assert_eq!(live.input, 150);
        assert_eq!(live.output, 30);
        assert_eq!(live.cache_creation, Some(3));
        assert_eq!(live.cache_read, Some(7));
        assert_eq!(live.unreported, 1);
        assert_eq!(live.parts().cost, "$0.0364 + subscription (usage unknown)");
    }
}
