use super::*;
use crate::agent::testkit::{input, owes};
use crate::bus::Idle;
use crate::bus::post::Source;
use crate::bus::{Emitter as Recorder, FleetBus, Lease, Run, ScheduleId, commits};
use crate::failure::{RecordingFailure, RecordingStage};
use crate::provider::Selected;
use crate::record::{
    BirthKind, Cause, Control, Decision, Forensic, JobId, Post, PostId, Record, Started,
};
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::CancelCause;
use ral_core::process::SessionScope;
use ral_core::protocol::RecordedGrants;
use ral_core::test_helper::eventually;
use std::sync::{Barrier, mpsc};

mod acceptance;
mod admission;
mod folders;
mod idle;
mod jobs;
mod queue;
mod reports;
mod rest;
mod sync;
mod taken;
mod wakeups;

const WAIT: Duration = Duration::from_secs(5);

fn started(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: Selected::for_test("test-model"),
        grants: RecordedGrants::default(),
        began: None,
    }
}

fn mailbox() -> (TestDir, AgentMailbox) {
    let (dir, _, mailbox) = journaled("mailbox");
    (dir, mailbox)
}

fn journaled(label: &str) -> (TestDir, Recorder, AgentMailbox) {
    let (publisher, _feed) = FleetBus::session();
    let dir = OwnDir::for_test(label).unwrap();
    let scope = SessionScope::default();
    let (run, _) = Run::start(
        &dir,
        &scope,
        publisher,
        Decision::Start {
            started: started("root"),
            tools: false,
            place: None,
            returns: false,
            machine: false,
            system: "system".into(),
        },
    )
    .unwrap();
    let journal = run.emitter(AgentId::new(0));
    let mailbox = attach(&journal, scope.child());
    (dir, journal, mailbox)
}

fn attach(journal: &Recorder, home: ScopeNode) -> AgentMailbox {
    let returns = false;
    let reports_to = ReportsTo::Human { returns };
    let who = identity(AgentId::new(0), "root", home, reports_to);
    let mailbox = AgentMailbox::new(who, journal.run().clone());
    journal.attach().unwrap();
    mailbox
}

/// An identity without spawn fuel.
fn identity(id: AgentId, name: &str, home: ScopeNode, reports_to: ReportsTo) -> Arc<AgentIdentity> {
    Arc::new(AgentIdentity {
        id,
        name: name.into(),
        fuel: 0,
        home,
        reports_to,
    })
}

fn row(text: &str) -> SideRow {
    Forensic::SystemNote { text: text.into() }.into()
}

fn rows(text: &str) -> NonEmpty<SideRow> {
    NonEmpty::one(row(text))
}

fn helper_of(parent: &AgentMailbox, text: &str, idle: Duration) -> AgentMailbox {
    let run = parent.address().run();
    let id = run.allocate().unwrap();
    let reports_to = ReportsTo::Parent {
        parent: parent.address().who().clone(),
        idle: Idle::After(idle),
    };
    let who = identity(id, "helper", parent.home().child(), reports_to);
    let kind = BirthKind::Helper {
        task: text.into(),
        memory: crate::record::Memory::Amnemon,
    };
    let rows = vec![row("spawn")];
    let name = run.hold_name(id, &who.name);
    let (helper, commit) = parent
        .birth((name, who), started("helper"), kind, "system".into(), rows)
        .unwrap();
    run.certify(commit.number()).unwrap();
    run.emitter(id).attach().unwrap();
    helper
}

/// Post `text` from a peer of `target`'s, which the caller keeps alive.
#[must_use]
fn peer_message(target: &AgentMailbox, text: &str) -> AgentMailbox {
    let peer = helper_of(target, "fixture task", WAIT);
    peer.message(target.address(), text, |accepted| {
        row(if accepted.is_ok() {
            "posted"
        } else {
            "refused"
        })
    })
    .unwrap();
    peer
}

fn cut(address: &AgentAddress) {
    address
        .run()
        .exit_root(address.who().root().id, Cause::Cancelled);
}

/// The address's own handle on the writer.
fn journal_of(address: &AgentAddress) -> Recorder {
    address.run().emitter(address.id())
}

fn booking_of(address: &AgentAddress, post: PostId) -> Option<u64> {
    address
        .inspect(|view| match view.mail().post(post)?.sender {
            Sender::Wakeup { booking, .. } => Some(booking),
            _ => None,
        })
        .unwrap()
}

fn take_input(mut taken_items: TakenItems<'_>, follow_up: FollowUp) -> (Post, Option<Extra>) {
    input(
        taken_items
            .take(follow_up, Vec::new(), None)
            .unwrap()
            .unwrap()
            .1,
    )
}

fn take_with(mailbox: &mut AgentMailbox, follow_up: FollowUp) -> ((Post, Option<Extra>), Lease) {
    match mailbox.next() {
        Next::Take {
            taken_items,
            exchange,
        } => (take_input(taken_items, follow_up), exchange),
        _ => panic!("expected input and its exchange"),
    }
}

fn take(mailbox: &mut AgentMailbox) -> ((Post, Option<Extra>), Lease) {
    take_with(mailbox, FollowUp::Nothing)
}

fn next_command(mailbox: &mut AgentMailbox) -> Command {
    let Next::Command(mut taken_items) = mailbox.next() else {
        panic!("expected a command")
    };
    let (_, Unit::Command(_, command)) = taken_items
        .take(FollowUp::Nothing, Vec::new(), None)
        .unwrap()
        .unwrap()
    else {
        panic!("expected a command")
    };
    command
}

fn start(mailbox: &mut AgentMailbox) -> Lease {
    mailbox.address().say("start").unwrap();
    let ((post, _), exchange) = take_with(mailbox, FollowUp::Job);
    assert!(matches!(post.sender, Sender::Human) && post.text == "start");
    exchange
}

enum Taken {
    Input(Post),
    Command(Command),
}

fn drain(mailbox: &mut AgentMailbox) -> Vec<Taken> {
    let mut taken_items = mailbox.drain();
    let mut taken = Vec::new();
    while let Some(unit) = taken_items.front() {
        if matches!(unit, Unit::Join(_)) {
            let _ = taken_items.join().unwrap().expect("a queued join");
        } else if let Some((_, unit)) = taken_items
            .take(FollowUp::Nothing, Vec::new(), None)
            .unwrap()
        {
            taken.push(match unit {
                Unit::Command(_, command) => Taken::Command(command),
                unit => Taken::Input(input(unit).0),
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
    assert!(matches!(mailbox.next(), Next::Settled { stopped: mark, .. } if mark == stopped));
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
