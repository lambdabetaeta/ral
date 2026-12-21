use super::Sink;
use crate::bus::{FleetBus, Signal};
use crate::record::{AgentId, Born, Commit, Forensic, NonEmpty, Record, Recorded, Transient};
use ral_core::protocol::RecordedGrants;

#[derive(Default)]
struct Trace(Vec<(Option<AgentId>, String)>);

impl Sink for Trace {
    fn born(&mut self, id: AgentId, born: &Born) {
        self.0.push((Some(id), format!("born {}", born.name)));
    }

    fn fact(&mut self, id: AgentId, record: &Recorded<Record>) {
        let Record::Forensic(Forensic::SystemNote { text }) = record.value() else {
            panic!("the test commits only system notes")
        };
        self.0.push((Some(id), text.clone()));
    }

    fn synced(&mut self, through: u64) {
        self.0.push((None, format!("synced {through}")));
    }

    fn transient(&mut self, id: AgentId, transient: &Transient) {
        assert!(matches!(transient, Transient::Boundary));
        self.0.push((Some(id), "boundary".into()));
    }
}

#[test]
fn accept_routes_birth_sync_commit_records_and_transient_in_feed_order() {
    let (publisher, feed) = FleetBus::session();
    let id = AgentId::new(0);
    let dir = ral_core::own::OwnDir::for_test("bus-sink").unwrap();
    let scope = ral_core::process::SessionScope::default();
    let (run, _, _) = crate::record::RunLog::found(
        &dir,
        &scope,
        publisher.sink(),
        crate::record::Started {
            lineage: crate::record::Lineage::Found { resumable: false },
            name: "root".into(),
            selected: crate::provider::Selected::for_test("test"),
            grants: RecordedGrants::default(),
        },
        String::new(),
    )
    .unwrap();
    let recorder = run.emitter(id);
    recorder
        .attach("root".into(), None, None, &scope.child())
        .unwrap();
    let committed = recorder
        .commit(NonEmpty {
            first: Forensic::SystemNote {
                text: "first".into(),
            }
            .into(),
            rest: vec![
                Forensic::SystemNote {
                    text: "second".into(),
                }
                .into(),
            ],
        })
        .unwrap();
    recorder.sync().unwrap();
    recorder.transient(Transient::Boundary);

    #[derive(Default)]
    struct Batches(Vec<(AgentId, u64, usize)>);

    impl Sink for Batches {
        fn commit(&mut self, id: AgentId, commit: &Commit) {
            self.0
                .push((id, commit.number(), commit.records().iter().count()));
        }
    }

    let mut batches = Batches::default();
    let mut trace = Trace::default();
    for signal in feed.rx().drain_pending() {
        if let Signal::Commit(line) = &signal {
            batches.accept(Signal::Commit(line.clone()));
        }
        trace.accept(signal);
    }
    assert_eq!(batches.0, [(id, committed.number(), 2)]);

    assert_eq!(
        trace.0,
        [
            (Some(id), "born root".into()),
            (Some(id), "first".into()),
            (Some(id), "second".into()),
            (None, format!("synced {}", committed.number())),
            (Some(id), "boundary".into()),
        ]
    );
}
