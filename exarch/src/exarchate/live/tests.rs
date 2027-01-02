use super::super::emitter::tests::{helper, started};
use super::*;
use crate::agent::testkit;
use crate::record::Unavailable;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);
const AGENT: AgentId = AgentId::new(0);

impl LiveStates {
    /// How often `agent` was written, and what it does now.
    pub(crate) fn seen(&self, agent: AgentId) -> Option<(u64, Vitals)> {
        self.0
            .get(&agent)
            .map(|live| (live.rev, live.vitals.clone()))
    }

    /// The bytes of memory that unfinished text takes.
    pub(crate) fn kept(&self) -> usize {
        self.0
            .values()
            .map(|live| live.answer.text.capacity() + live.thought.text.capacity())
            .sum()
    }
}

/// The agents that a reader from the start is told of.
fn told(live: &Live) -> Vec<LiveUpdate> {
    live.look(|state| state.agents.changed(&mut SentStates::default()))
}

/// Park a waiter until `seen`, then `write`, and hear that it woke.
fn wakes(seen: impl Fn(&State) -> bool + Send + Sync, write: impl FnOnce(&Live)) {
    let live = Live::new(Cursor::start());
    let (looked, first) = mpsc::channel();
    thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            live.wait(Some(Instant::now() + WAIT), |state| {
                let _ = looked.send(());
                seen(state).then_some(())
            })
        });
        first.recv().unwrap();
        // The waiter holds the lock until it waits, so this write finds it waiting.
        write(&live);
        assert_eq!(waiter.join().unwrap(), Some(()));
    });
}

#[test]
fn every_write_wakes_a_waiter() {
    let here = |state: &State| !state.agents.changed(&mut SentStates::default()).is_empty();
    wakes(here, |live| live.born(AGENT, true));
    wakes(here, |live| live.hear(AGENT, Transient::Token("a".into())));
    let cursors = LogCursors {
        written: Cursor { commit: 1, end: 1 },
        certified: Cursor::start(),
    };
    wakes(
        move |state| state.cursors == cursors,
        |live| live.advance(&[], cursors),
    );
    wakes(
        |state| !state.troubles.is_empty(),
        |live| live.trouble("t".into()),
    );
    let beside = std::sync::atomic::AtomicBool::new(false);
    let set = std::sync::atomic::Ordering::SeqCst;
    wakes(
        |_| beside.load(set),
        |live| {
            beside.store(true, set);
            live.wake();
        },
    );
}

#[test]
fn an_agent_is_told_as_born_only_once_its_birth_is_certified() {
    let (_dir, scope, exarchate) = started("live-born");
    let home = scope.child();
    exarchate
        .emitter(AGENT)
        .attach_for_test("root", None, &home)
        .unwrap();
    let (child, birth) = helper(&exarchate);
    let emitter = exarchate.emitter(child);
    let early = emitter.attach_for_test("helper", Some(AGENT), &home.child());
    assert!(matches!(early, Err(Unavailable::Ended)));
    assert_eq!(told(exarchate.live()).len(), 1);
    exarchate.certify(birth.number()).unwrap();
    assert!(
        exarchate
            .live()
            .look(|state| state.cursors.certified.commit)
            >= birth.number()
    );
    emitter
        .attach_for_test("helper", Some(AGENT), &home.child())
        .unwrap();
    assert_eq!(told(exarchate.live()).len(), 2);
}

#[test]
fn whoever_sees_the_exarchate_ended_sees_its_last_line() {
    let host = testkit::host(testkit::trunk(false));
    let directory = host.directory();
    directory.end();
    let cursors = directory
        .live()
        .wait(Some(Instant::now() + WAIT), |state| {
            state.agents.ended().then_some(state.cursors)
        })
        .expect("the root dies");
    let log = directory.record().unwrap().metadata().unwrap().len();
    assert_eq!(cursors.written.end, log);
}

#[test]
fn a_death_keeps_its_cause_and_words_a_roots_failure() {
    let live = Live::new(Cursor::start());
    live.born(AGENT, true);
    let reason = Cause::Panicked("boom".into());
    live.hear(AGENT, Transient::Token("unfinished".into()));
    let died = Transient::Died {
        reason: reason.clone(),
        fault: None,
        failures: Vec::new(),
    };
    live.hear(AGENT, died);
    let words = vec![reason.explain()];
    let death = || live.look(|state| state.agents.death(AGENT));
    assert_eq!(death(), Some((reason, words.clone())));
    assert_eq!(told(&live)[0].vitals.gone, Some(words));
    assert_eq!(live.look(|state| state.agents.kept()), 0);
    // A connection may tell of its silence as late as this.
    let writes = || live.look(|state| state.agents.seen(AGENT).unwrap().0);
    let at_death = writes();
    live.hear(AGENT, Transient::ShellSilent(true));
    assert_eq!(writes(), at_death, "the dead do nothing more");
}

#[test]
fn a_reader_that_does_not_read_holds_up_nobody() {
    let live = Arc::new(Live::new(Cursor::start()));
    let mut sent = SentStates::default();
    live.born(AGENT, true);
    drop(live.look(|state| state.agents.changed(&mut sent)));
    let parked = Arc::clone(&live);
    let (looked, first) = mpsc::channel();
    let waiter = thread::spawn(move || {
        parked.wait(None, |state| {
            let _ = looked.send(());
            (!state.troubles.is_empty()).then_some(())
        })
    });
    first.recv().unwrap();
    let writer = Arc::clone(&live);
    let (done, written) = mpsc::channel();
    let _writer = thread::spawn(move || {
        for _ in 0..1000 {
            writer.hear(AGENT, Transient::Token("a".into()));
        }
        done.send(()).unwrap();
    });
    written.recv_timeout(WAIT).expect("no writer waits");
    let [update] = &live.look(|state| state.agents.changed(&mut sent))[..] else {
        panic!("the one agent changed");
    };
    assert_eq!(update.answer.add.len(), 1000);
    live.trouble("done".into());
    assert_eq!(waiter.join().unwrap(), Some(()));
}
