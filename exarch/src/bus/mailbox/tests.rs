use super::*;
use crate::bus::FleetBus;
use crate::record::{Control, Forensic, Lineage, Record, RunLog, Started, commits};
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::SessionScope;
use ral_core::protocol::RecordedGrants;
use ral_core::test_helper::eventually;
use std::sync::{Barrier, mpsc};

mod acceptance;
mod admission;
mod hands;
mod hold;
mod integration;
mod jobs;
mod preface;
mod queue;
mod reports;
mod rest;
mod sync;
mod wakeups;

const WAIT: Duration = Duration::from_secs(5);

fn started(name: &str, lineage: Lineage) -> Started {
    Started {
        lineage,
        name: name.into(),
        selected: Selected::for_test("test-model"),
        grants: RecordedGrants::default(),
    }
}

fn mailbox(admission: Admission) -> AgentMailbox {
    let journal = Recorder::none();
    let state = ControlState::replay_for_test(&journal);
    attach(journal, admission, SessionScope::default().child(), state)
}

fn journaled(admission: Admission, label: &str) -> (TestDir, Recorder, AgentMailbox) {
    let (publisher, _feed) = FleetBus::session();
    let dir = OwnDir::for_test(label).unwrap();
    let scope = SessionScope::default();
    let (run, state, _) = RunLog::found(
        &dir,
        &scope,
        publisher.sink(),
        started("root", Lineage::Found { resumable: false }),
        "system".into(),
    )
    .unwrap();
    let journal = run.emitter(AgentId::new(0));
    let mailbox = attach(journal.clone(), admission, scope.child(), state);
    (dir, journal, mailbox)
}

fn attach(
    journal: Recorder,
    admission: Admission,
    home: ScopeNode,
    state: ControlState,
) -> AgentMailbox {
    journal.attach("root".into(), None, None, &home).unwrap();
    AgentMailbox::new(
        AgentIdentity {
            id: AgentId::new(0),
            name: "root".into(),
            started: Instant::now(),
            parent: None,
            fuel: 0,
            home,
            admission,
            returns: false,
            journal,
            barrier: Arc::default(),
        },
        state,
        None,
    )
}

fn rows(text: &str) -> NonEmpty<Presentation> {
    NonEmpty::one(Forensic::SystemNote { text: text.into() }.into())
}

fn helper_of(parent: &AgentAddress, text: &str, idle: Duration) -> AgentMailbox {
    let run = parent.0.journal.run();
    let id = run.allocate().unwrap();
    let journal = run.emitter(id);
    let terms = AgentIdentity {
        id,
        name: "helper".into(),
        started: Instant::now(),
        parent: Some(parent.clone()),
        fuel: 0,
        home: parent.home().child(),
        admission: Admission::Parent { idle },
        returns: true,
        journal: journal.clone(),
        barrier: parent.0.barrier.clone(),
    };
    let task = AgentMessage {
        from: parent.id(),
        from_name: parent.name().into(),
        text: text.into(),
    };
    let mut helper = None;
    let commit = parent
        .birth(
            started(
                "helper",
                Lineage::Helper {
                    parent: parent.id(),
                },
            ),
            id,
            Some(task),
            None,
            None,
            rows("spawn").into_iter().collect(),
            "system".into(),
            |state, _, input| {
                helper = Some(AgentMailbox::new(terms, state, input));
            },
        )
        .unwrap();
    let helper = helper.unwrap();
    run.sync_through(commit.number()).unwrap();
    journal
        .attach(
            "helper".into(),
            Some(parent.id()),
            None,
            &helper.address().0.home,
        )
        .unwrap();
    helper
}

fn peer_message(target: &AgentAddress, text: &str) {
    let peer = helper_of(target, "fixture task", WAIT);
    peer.address()
        .message(target, text.into(), |accepted| {
            rows(if accepted { "posted" } else { "refused" })
        })
        .unwrap();
}

fn cut(address: &AgentAddress) {
    let (root, home) = &address.0.root;
    address.0.journal.run().seal_root(*root, Cause::Cancelled);
    home.cancel(CancelCause::Cancelled);
    address.0.notify();
}

fn next(mailbox: &mut AgentMailbox, owing: bool) -> Next<'_> {
    mailbox.next_with(owing, |_| None)
}

fn booking_of(address: &AgentAddress, post: PostId) -> Option<u64> {
    address
        .inspect(|view| match view.mail().post(post)?.sender {
            Sender::Wakeup { booking, .. } => Some(booking),
            _ => None,
        })
        .unwrap()
}

fn combined(inputs: NonEmpty<(PostId, Input)>) -> Input {
    let (_, input) = inputs.first;
    if inputs.rest.is_empty() {
        return input;
    }
    let Input::Human { mut text, preface } = input else {
        panic!("only humans are grouped")
    };
    for (_, fragment) in inputs.rest {
        let Input::Human {
            text: fragment,
            preface: None,
        } = fragment
        else {
            panic!("only the head carries a preface")
        };
        text.push('\n');
        text.push_str(&fragment);
    }
    Input::Human { text, preface }
}

fn take_input(mut hand: Hand<'_>, then: Then) -> Input {
    let (_, Unit::Input(inputs)) = hand.take(then, Vec::new()).unwrap().unwrap() else {
        panic!("expected input")
    };
    combined(inputs)
}

fn take_with(mailbox: &mut AgentMailbox, then: Then) -> (Input, Lease) {
    match next(mailbox, false) {
        Next::Take { hand, exchange } => (take_input(hand, then), exchange),
        _ => panic!("expected input and its exchange"),
    }
}

fn take(mailbox: &mut AgentMailbox) -> (Input, Lease) {
    take_with(mailbox, Then::Nothing)
}

fn next_command(mailbox: &mut AgentMailbox) -> Command {
    let Next::Hand(mut hand) = next(mailbox, false) else {
        panic!("expected a command")
    };
    let (_, Unit::Command(_, command)) = hand.take(Then::Nothing, Vec::new()).unwrap().unwrap()
    else {
        panic!("expected a command")
    };
    command
}

fn start(mailbox: &mut AgentMailbox) -> Lease {
    mailbox.address().steer("start".into(), None).unwrap();
    let (input, exchange) = take_with(mailbox, Then::Job);
    assert!(matches!(input, Input::Human { text, .. } if text == "start"));
    exchange
}

enum Taken {
    Input(Input),
    Command(Command),
    Join(AgentId),
}

fn drain(mailbox: &mut AgentMailbox) -> Vec<Taken> {
    let mut hand = mailbox.drain();
    let mut taken = Vec::new();
    while let Some(unit) = hand.front() {
        if matches!(unit, Unit::Join(_)) {
            taken.extend(hand.join().unwrap().map(Taken::Join));
        } else if let Some((_, unit)) = hand.take(Then::Nothing, Vec::new()).unwrap() {
            taken.push(match unit {
                Unit::Input(inputs) => Taken::Input(combined(inputs)),
                Unit::Command(_, command) => Taken::Command(command),
                Unit::Join(_) => unreachable!(),
            });
        }
    }
    taken
}

fn depth(mailbox: &AgentMailbox, source: Source) -> u64 {
    mailbox
        .address()
        .source_depths()
        .into_iter()
        .find(|(kind, _)| *kind == source)
        .expect("every source has a depth")
        .1
}

fn settled(mailbox: &mut AgentMailbox, stopped: bool) {
    assert!(matches!(next(mailbox, false), Next::Settled { stopped: mark, .. } if mark == stopped));
    mailbox
        .address()
        .inspect(|view| {
            assert!(view.mail().job().is_none());
            assert!(view.rest_since().is_some());
        })
        .unwrap();
}

fn wait_until(mut probe: impl FnMut() -> bool) -> bool {
    eventually(WAIT, || probe().then_some(())).is_some()
}
