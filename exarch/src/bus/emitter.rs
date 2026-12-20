//! One fleet owns a [`Publisher`] and hands its [`FleetBus`] to the host.
//! The publisher meters appends independently of the feed's lifetime.

use super::channel::{BusReceiver, BusSender, WeakSender, channel};
use super::signal::Signal;
use crate::provider::Usage;
use crate::record::AgentId;
use crate::record::{Born, Commit, Forensic, Publish, Record, Transient};
use ral_core::sync::LockExt;
use std::sync::{Arc, Mutex};

/// The fleet's usage accumulator, updated at append.
#[derive(Clone, Default)]
pub(crate) struct UsageMeter(Arc<Mutex<Usage>>);

impl UsageMeter {
    pub(crate) fn add(&self, u: Usage) {
        *self.0.lock_ignore_poison() += u;
    }

    pub(crate) fn total(&self) -> Usage {
        *self.0.lock_ignore_poison()
    }
}

struct FleetSink {
    id: AgentId,
    publisher: Arc<Publisher>,
}

impl Publish for FleetSink {
    fn commit(&self, commit: Commit) {
        for recorded in commit.records() {
            if let Record::Forensic(Forensic::UsageDelta { usage, .. }) = recorded.value() {
                self.publisher.meter.add(*usage);
            }
        }
        self.publisher.send(Signal::Commit(self.id, commit));
    }

    fn synced(&self, through: u64) {
        self.publisher.send(Signal::Synced {
            agent: self.id,
            through,
        });
    }

    fn transient(&self, t: Transient) {
        self.publisher.transient(self.id, t);
    }
}

/// The immutable outbound edge shared by the fleet and its record sinks.
pub(crate) struct Publisher {
    tx: WeakSender,
    meter: UsageMeter,
}

impl Publisher {
    fn send(&self, sig: Signal) {
        drop(self.tx.send_signal(sig));
    }

    pub(crate) fn born(&self, id: AgentId, born: Born) {
        self.send(Signal::Born(id, born));
    }

    pub(crate) fn sink(self: &Arc<Self>, id: AgentId) -> Box<dyn Publish> {
        Box::new(FleetSink {
            id,
            publisher: Arc::clone(self),
        })
    }

    pub(crate) fn transient(&self, id: AgentId, t: Transient) {
        self.send(Signal::Transient(id, t));
    }

    pub(crate) fn meter(&self) -> UsageMeter {
        self.meter.clone()
    }
}

/// The single owned feed. Dropping it disconnects delivery, not accounting.
pub(crate) struct FleetBus {
    _tx: BusSender,
    rx: BusReceiver,
}

impl FleetBus {
    pub(crate) fn session() -> (Arc<Publisher>, Self) {
        let (tx, rx) = channel();
        let publisher = Arc::new(Publisher {
            tx: tx.downgrade(),
            meter: UsageMeter::default(),
        });
        (publisher, Self { _tx: tx, rx })
    }

    pub(crate) fn rx(&self) -> &BusReceiver {
        &self.rx
    }
}

#[cfg(test)]
mod tests {
    use super::FleetBus;
    use crate::bus::Signal;
    use crate::provider::Usage;
    use crate::record::{AgentId, Born, Emitter as Recorder, Forensic};

    #[test]
    fn durable_multiagent_totals_keep_cash_subscription_and_unknown_usage() {
        use crate::record::{AgentLog, Blocks, View, replay};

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
        for reversed in [false, true] {
            let (publisher, _feed) = FleetBus::session();
            let logs = [
                AgentLog::for_test(AgentId::new(0), "paid").unwrap().0,
                AgentLog::for_test(AgentId::new(1), "subscription")
                    .unwrap()
                    .0,
            ];
            for log in &logs {
                log.seam().attach(publisher.sink(log.id()));
            }
            let order = if reversed { [1, 0] } else { [0, 1] };
            for index in order {
                let _recorded = logs[index]
                    .seam()
                    .emit(Forensic::UsageDelta {
                        usage: [paid, subscription][index],
                        generation: None,
                        provider: None,
                    })
                    .unwrap();
            }
            let live = publisher.meter().total();
            assert_eq!(live.parts().cost, "$0.0364 + subscription");
            assert_eq!(live.input, 150);
            assert_eq!(live.output, 30);
            assert_eq!(live.cache_creation, Some(3));
            assert_eq!(live.cache_read, Some(7));
            let _recorded = logs[1]
                .seam()
                .emit(Forensic::UsageDelta {
                    usage: Usage::unreported(false),
                    generation: None,
                    provider: None,
                })
                .unwrap();
            let live = publisher.meter().total();
            assert_eq!(live.unreported, 1);
            assert!((live.dollars - paid.dollars).abs() < f64::EPSILON);
            assert_eq!(live.parts().cost, "$0.0364 + subscription (usage unknown)");
            let replayed = logs.iter().fold(Usage::default(), |total, log| {
                let path = log.dir().path().join("record.jsonl");
                total
                    + replay::<View>(
                        log.dir().open("record.jsonl").unwrap(),
                        &path,
                        Blocks::default(),
                    )
                    .unwrap()
                    .usage()
            });
            assert_eq!(
                serde_json::to_value(replayed).unwrap(),
                serde_json::to_value(live).unwrap()
            );
            assert_eq!(replayed.parts().cost, live.parts().cost);
            assert!(
                replayed
                    .to_string()
                    .ends_with(" · $0.0364 + subscription (usage unknown)")
            );
        }
    }

    #[test]
    fn session_meters_root_and_child_before_and_after_channel_closure() {
        let root_usage = Usage {
            input: 100,
            output: 20,
            dollars: 0.5,
            ..Usage::default()
        };
        let child_usage = Usage {
            input: 7,
            output: 3,
            dollars: 0.125,
            ..Usage::default()
        };

        let (publisher, feed) = FleetBus::session();
        let root_id = AgentId::new(0);
        let child_id = AgentId::new(1);
        let root_seam = Recorder::none();
        root_seam.attach(publisher.sink(root_id));
        let child_seam = Recorder::none();
        child_seam.attach_with(|| {
            publisher.born(
                child_id,
                Born {
                    reader: child_seam.reader(),
                    ..Born::for_test("helper", Some(root_id))
                },
            );
            publisher.sink(child_id)
        });
        let record_usage = || {
            for (seam, usage) in [(&root_seam, root_usage), (&child_seam, child_usage)] {
                let _recorded = seam
                    .emit(Forensic::UsageDelta {
                        usage,
                        generation: None,
                        provider: None,
                    })
                    .expect("a fileless seam still stamps");
            }
        };

        record_usage();

        let signals = feed.rx().drain_pending();
        assert!(matches!(signals.as_slice(), [
            Signal::Synced { agent: attached_root, through: 0 },
            Signal::Born(born_id, born),
            Signal::Synced { agent: attached_child, through: 0 },
            Signal::Commit(committing_root, _),
            Signal::Commit(committing_child, _),
        ] if *attached_root == root_id && *attached_child == child_id && *born_id == child_id && born.name == "helper" && born.parent == Some(root_id)
            && *committing_root == root_id && *committing_child == child_id));
        let total = publisher.meter().total();
        assert_eq!(total.input, 107);
        assert_eq!(total.output, 23);
        assert!((total.dollars - 0.625).abs() < f64::EPSILON);

        let meter = publisher.meter();
        drop(feed);
        drop(publisher);
        record_usage();

        let total = meter.total();
        assert_eq!(
            total.input, 214,
            "both record seams meter without a channel"
        );
        assert_eq!(total.output, 46);
        assert!((total.dollars - 1.25).abs() < f64::EPSILON);
    }
}
