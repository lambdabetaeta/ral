use super::Sink;
use crate::bus::seam::tests::founded;
use crate::bus::{Born, Signal};
use crate::record::{AgentId, Commit, Forensic, NonEmpty, Record, Recorded, Transient};

const ROOT: AgentId = AgentId::new(0);

#[derive(Default)]
struct Trace(Vec<String>);

impl Sink for Trace {
    fn born(&mut self, id: AgentId, born: &Born) {
        self.0.push(format!("{id} born {}", born.name));
    }

    fn fact(&mut self, id: AgentId, record: &Recorded<Record>) {
        let Record::Forensic(Forensic::SystemNote { text }) = record.value() else {
            panic!("the test commits only system notes")
        };
        self.0.push(format!("{id} {text}"));
    }

    fn transient(&mut self, id: AgentId, transient: &Transient) {
        assert!(matches!(transient, Transient::Boundary));
        self.0.push(format!("{id} boundary"));
    }
}

#[derive(Default)]
struct Batches(Vec<(AgentId, u64, usize)>);

impl Sink for Batches {
    fn commit(&mut self, id: AgentId, commit: &Commit) {
        let rows = commit.records().iter().count();
        self.0.push((id, commit.number(), rows));
    }
}

#[test]
fn accept_routes_birth_commit_records_and_transient_in_feed_order() {
    let (_dir, scope, feed, run) = founded("bus-sink");
    let recorder = run.emitter(ROOT);
    recorder
        .attach("root".into(), None, None, &scope.child())
        .unwrap();
    let note = |text: &str| Forensic::SystemNote { text: text.into() }.into();
    let committed = recorder
        .commit(NonEmpty {
            first: note("first"),
            rest: vec![note("second")],
        })
        .unwrap();
    recorder.transient(Transient::Boundary);

    let mut batches = Batches::default();
    let mut trace = Trace::default();
    for signal in feed.rx().drain_pending() {
        if let Signal::Commit(line) = &signal {
            batches.accept(Signal::Commit(line.clone()));
        }
        trace.accept(signal);
    }
    assert_eq!(batches.0, [(ROOT, committed.number(), 2)]);
    assert_eq!(
        trace.0,
        ["0 born root", "0 first", "0 second", "0 boundary"]
    );
}
