use super::*;
use crate::record::{
    Control, Forensic, RECORD, Record, ScheduleOrigin, Started, commits, read_records,
};
use ral_core::data::FOValue;
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::SessionScope;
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

const QUIET: bool = false;
const WAIT: Duration = Duration::from_secs(5);

fn mailbox(admission: Admission) -> AgentMailbox {
    recorded_mailbox(admission, Recorder::none())
}

fn recorded_mailbox(admission: Admission, record: Recorder) -> AgentMailbox {
    configured_mailbox(
        admission,
        record,
        SessionScope::default().child(),
        None,
        matches!(admission, Admission::Parent { .. }),
    )
}

fn journaled(admission: Admission, label: &str) -> (TestDir, Recorder, AgentMailbox) {
    let dir = OwnDir::for_test(label).unwrap();
    let journal = Recorder::create(&dir).unwrap();
    let mailbox = recorded_mailbox(admission, journal.clone());
    (dir, journal, mailbox)
}

fn configured_mailbox(
    admission: Admission,
    record: Recorder,
    home: ScopeNode,
    parent: Option<AgentAddress>,
    returns: bool,
) -> AgentMailbox {
    record.bind(home.clone());
    let helper = matches!(admission, Admission::Parent { .. });
    let id = AgentId::new(if helper { 8 } else { 7 });
    let name = if helper { "helper" } else { "parent" };
    let log_dir = OwnDir::temp_for_test().unwrap();
    let (control, _) = record
        .begin(
            Started {
                session_id: id,
                name: name.into(),
                parent: helper.then_some(AgentId::new(7)),
                returns,
                selected: Selected::for_test("test-model"),
                log_dir: std::path::PathBuf::default(),
                at_unix_ms: 0,
                grants: ral_core::protocol::RecordedGrants::default(),
            },
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
    AgentMailbox::new(
        AgentIdentity {
            id,
            name: name.into(),
            log_dir,
            started: Instant::now(),
            parent,
            fuel: 0,
            home,
            admission,
            journal: record,
            barrier: Arc::default(),
        },
        control,
    )
}

fn helper() -> AgentMailbox {
    mailbox(Admission::Parent {
        idle: Duration::from_secs(60),
    })
}

fn helper_of(parent: &AgentMailbox) -> AgentMailbox {
    configured_mailbox(
        Admission::Parent {
            idle: Duration::from_secs(60),
        },
        Recorder::none(),
        parent.address().home().child(),
        Some(parent.address().clone()),
        true,
    )
}

fn publish(address: &AgentAddress, status: ChildStatus) {
    address.deliver_report(status).unwrap();
}

fn combined(inputs: NonEmpty<(PostId, Input)>) -> Input {
    let (_, input) = inputs.first;
    if inputs.rest.is_empty() {
        return input;
    }
    let Input::Human { mut text, preface } = input else {
        panic!("only humans are grouped");
    };
    for (_, fragment) in inputs.rest {
        let Input::Human {
            text: fragment,
            preface: None,
        } = fragment
        else {
            panic!("only the head can carry a preface");
        };
        text.push('\n');
        text.push_str(&fragment);
    }
    Input::Human { text, preface }
}

fn take_input(mut hand: Hand<'_>, then: Then) -> Input {
    let (_, Unit::Input(inputs)) = hand.take(then, Vec::new()).unwrap().unwrap() else {
        panic!("expected an input unit");
    };
    combined(inputs)
}

fn take_with(mailbox: &mut AgentMailbox, then: Then) -> (Input, Lease) {
    match mailbox.next(QUIET) {
        Next::Take { hand, exchange } => (take_input(hand, then), exchange),
        _ => panic!("expected an input and its exchange"),
    }
}

fn take(mailbox: &mut AgentMailbox) -> (Input, Lease) {
    take_with(mailbox, Then::Nothing)
}

fn next_command(mailbox: &mut AgentMailbox) -> Command {
    let Next::Hand(mut hand) = mailbox.next(QUIET) else {
        panic!("expected a command hand");
    };
    let (_, Unit::Command(_, command)) = hand.take(Then::Nothing, Vec::new()).unwrap().unwrap()
    else {
        panic!("expected a command");
    };
    command
}

fn next_join(mailbox: &mut AgentMailbox) -> AgentId {
    let Next::Hand(mut hand) = mailbox.next(QUIET) else {
        panic!("expected a join hand");
    };
    hand.join().unwrap().expect("expected a join")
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

fn task(text: &str) -> Input {
    Input::Task(AgentMessage {
        from: AgentId::new(7),
        from_name: "parent".into(),
        text: text.into(),
    })
}

fn message(text: &str, parent: bool) -> Input {
    Input::Message(AgentMessage {
        from: AgentId::new(if parent { 7 } else { 9 }),
        from_name: "review".into(),
        text: text.into(),
    })
}

fn child(status: ChildStatus) -> Input {
    Input::Child {
        id: AgentId::new(8),
        name: "helper".into(),
        status,
        elapsed: Duration::from_secs(2),
    }
}

fn wakeup(booking: u64, text: &str) -> Input {
    Input::Wakeup {
        booking,
        text: text.into(),
    }
}

fn surface() -> Input {
    Input::Surface { done: None }
}

fn fence(mailbox: &AgentMailbox) -> (Commit, u64) {
    mailbox
        .fence(NonEmpty::one(
            Forensic::SystemNote {
                text: "new engine".into(),
            }
            .into(),
        ))
        .unwrap()
        .unwrap()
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
    assert!(matches!(mailbox.next(QUIET), Next::Settled { stopped: mark, .. } if mark == stopped));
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
