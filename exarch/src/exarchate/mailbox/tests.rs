use super::*;
use crate::agent::testkit::{input, owes, post, said, settle_next};
use crate::exarchate::IdleLimit;
use crate::exarchate::post::Source;
use crate::exarchate::{Emitter as Recorder, Exarchate, Lease, commits};
use crate::failure::{RecordingFailure, RecordingStage};
use crate::provider::ModelSelection;
use crate::record::{
    AgentCommand, BirthKind, Cause, Control, Decision, Forensic, JobId, NonEmpty, Post, PostId,
    Record, Sender, Started, Status, grouped,
};
use ral_core::data::FOValue;
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::CancelCause;
use ral_core::process::SessionScope;
use ral_core::protocol::RecordedGrants;
use ral_core::test_helper::eventually;
use std::sync::{Barrier, mpsc};
use std::time::Duration;

mod acceptance;
mod admission;
mod dismissal;
mod folders;
mod idle;
mod jobs;
mod offered;
mod posts;
mod queue;
mod quiesced;
mod reports;
mod sync;
mod wakeups;

impl AgentMailbox {
    /// [`Self::wait`], after no exchange.
    pub(crate) fn next(&mut self) -> Next<'_> {
        self.wait(&Status::Failed(Cause::NoReply))
    }

    /// Pay without [`Self::reply`]'s rules.
    pub(crate) fn deliver_report(&self, status: Status<FOValue>) -> Result<(), Unavailable> {
        let mut guard = self.exarchate().lock()?;
        let _ = guard.live_agent(self.id())?;
        if self.parent().is_none() && guard.view(&self.who)?.mail().answering().is_none() {
            return Ok(());
        }
        let line = guard.pay(&self.who, status, None, Vec::new(), None)?;
        drop(guard);
        self.exarchate().certify(line)
    }
}

impl AgentAddress {
    /// A post of the shell's that bears no ending.
    pub(crate) fn post_note(&self) {
        let mut guard = self.exarchate().lock().unwrap();
        guard.surface_post(self.id(), "note".into(), Vec::new(), None, None);
    }
}

const WAIT: Duration = Duration::from_secs(5);

fn started(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: ModelSelection::for_test("test-model"),
        grants: RecordedGrants::default(),
        began: None,
    }
}

fn mailbox() -> (TestDir, AgentMailbox) {
    let (dir, _, mailbox) = journaled("mailbox");
    (dir, mailbox)
}

fn journaled(label: &str) -> (TestDir, Recorder, AgentMailbox) {
    let dir = OwnDir::for_test(label).unwrap();
    let scope = SessionScope::default();
    let (exarchate, _) = Exarchate::start(
        &dir,
        &scope,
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
    let journal = exarchate.emitter(AgentId::new(0));
    let mailbox = attach(&journal, scope.child());
    (dir, journal, mailbox)
}

fn attach(journal: &Recorder, home: ScopeNode) -> AgentMailbox {
    let returns = false;
    let reports_to = ReportsTo::Human { returns };
    let who = identity(AgentId::new(0), "root", home, reports_to);
    let mailbox = AgentMailbox::new(who, journal.exarchate().clone());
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
    let helper = unattached(parent, text, idle);
    journal_of(helper.address()).attach().unwrap();
    helper
}

/// A helper whose birth is certified and no more.
fn unattached(parent: &AgentMailbox, text: &str, idle: Duration) -> AgentMailbox {
    let exarchate = parent.address().exarchate();
    let name = exarchate.unnamed();
    let reports_to = ReportsTo::Parent {
        parent: parent.address().who().clone(),
        idle: IdleLimit::After(idle),
    };
    let who = identity(name.id(), name.as_arc(), parent.home().child(), reports_to);
    let kind = BirthKind::Helper {
        task: text.into(),
        memory: crate::record::Memory::Amnemon,
    };
    let rows = vec![row("spawn")];
    let (helper, commit) = parent
        .birth(
            (name, Arc::clone(&who)),
            started(&who.name),
            kind,
            "system".into(),
            rows,
            &SessionScope::default(),
        )
        .unwrap()
        .expect("nothing stops the birth");
    exarchate.certify(commit.number()).unwrap();
    helper
}

/// A listener below `parent`, born to hear [`listening`] and attached.
fn listener_of(parent: &AgentMailbox) -> AgentMailbox {
    let exarchate = parent.address().exarchate();
    let name = exarchate.name("ear").unwrap();
    let id = name.id();
    let above = ReportsTo::Listener(parent.address().who().clone());
    let who = identity(id, "ear", parent.home().child(), above);
    let kind = BirthKind::Listener(Box::new(crate::record::tests::listening("c0")));
    let (listener, commit) = parent
        .birth(
            (name, who),
            started("ear"),
            kind,
            "system".into(),
            Vec::new(),
            &SessionScope::default(),
        )
        .unwrap()
        .expect("nothing stops the birth");
    exarchate.certify(commit.number()).unwrap();
    exarchate.emitter(id).attach().unwrap();
    listener
}

/// Post `text` privately from a peer of `target`'s, which the caller keeps alive.
#[must_use]
fn peer_post(target: &AgentMailbox, text: &str) -> AgentMailbox {
    let peer = helper_of(target, "fixture task", WAIT);
    post(&peer, target.address(), text);
    peer
}

fn cut(address: &AgentAddress) {
    address
        .exarchate()
        .exit_root(address.who().root().id, Cause::Cancelled);
}

/// The address's own handle on the writer.
fn journal_of(address: &AgentAddress) -> Recorder {
    address.exarchate().emitter(address.id())
}

fn booking_of(address: &AgentAddress, post: PostId) -> Option<u64> {
    address
        .inspect(|view| match view.mail().post(post)?.sender {
            Sender::Wakeup { booking, .. } => Some(booking),
            _ => None,
        })
        .unwrap()
}

fn take_input(mut offered: OfferedItems<'_>, follow_up: FollowUp) -> (Post, Option<PostDetail>) {
    input(
        offered
            .take(follow_up, Vec::new(), None)
            .unwrap()
            .unwrap()
            .1,
    )
}

fn take_with(
    mailbox: &mut AgentMailbox,
    follow_up: FollowUp,
) -> ((Post, Option<PostDetail>), Lease) {
    match mailbox.next() {
        Next::Take { offered, exchange } => (take_input(offered, follow_up), exchange),
        _ => panic!("expected input and its exchange"),
    }
}

fn take(mailbox: &mut AgentMailbox) -> ((Post, Option<PostDetail>), Lease) {
    take_with(mailbox, FollowUp::Nothing)
}

fn next_command(mailbox: &mut AgentMailbox) -> AgentCommand {
    let Next::Command { mut offered, .. } = mailbox.next() else {
        panic!("expected a command")
    };
    let (_, OfferedItem::Command(_, command)) = offered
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
    Command(AgentCommand),
}

fn drain(mailbox: &mut AgentMailbox) -> Vec<Taken> {
    let mut offered = mailbox.drain().unwrap();
    let mut taken = Vec::new();
    while let Some(unit) = offered.front() {
        if matches!(unit, OfferedItem::Join(_)) {
            let _ = offered.join().unwrap().expect("a queued join");
        } else if let Some((_, unit)) = offered.take(FollowUp::Nothing, Vec::new(), None).unwrap() {
            taken.push(match unit {
                OfferedItem::Command(_, command) => Taken::Command(command),
                unit => Taken::Input(input(unit).0),
            });
        }
    }
    taken
}

/// Items pending of `source`; a human run is one, and a thread to join is the agents'.
fn depth(mailbox: &AgentMailbox, source: Source) -> u64 {
    let counted = mailbox.address().inspect(|view| {
        let posts = grouped(view.mail().pending())
            .filter(|run| Source::of(&run.first.1.sender) == source)
            .count();
        let joins = view.live_agent.filter(|_| source == Source::Agent);
        posts + joins.map_or(0, |live| live.joins.len())
    });
    counted.map_or(0, |items| items.try_into().expect("a count"))
}

fn settled(mailbox: &mut AgentMailbox, stopped: bool) {
    assert_eq!(settle_next(mailbox), stopped);
    mailbox
        .address()
        .inspect(|view| {
            assert!(view.mail().job().is_none());
            assert!(view.quiesced_since().is_some());
        })
        .unwrap();
}

fn wait_until(mut probe: impl FnMut() -> bool) -> bool {
    eventually(WAIT, || probe().then_some(())).is_some()
}
