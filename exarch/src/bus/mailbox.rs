//! One agent's address, and the owner's end of it.

use super::desk::{Desk, Queued, View};
use super::run::{Guard, Run};
use super::seam::rows_of;
use super::{AgentMessage, Emitter as Recorder, Read, Rewrite};
use crate::provider::Pick;
use crate::record::{
    AgentId, Authored, Commit, LocalControl, LocalRow, Memory, NonEmpty, PostId, Presentation,
    SeedKind, Sender, Status, Unavailable, Verb,
};
use ral_core::authority::policy::GrantStack;
use ral_core::data::FOValue;
use ral_core::path::CwdPath;
use ral_core::process::{CancelCause, Scope, ScopeNode};
use ral_core::shell::runtime::DoneEvent;
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

mod decision;
mod hand;
mod next;
mod ops;
mod queue;

pub(crate) use decision::DismissError;
pub(crate) use hand::{Hand, Then, Unit};
pub(crate) use next::Next;
pub(crate) use ops::{ScheduleBookError, StopAttempt};

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

pub(crate) enum Input {
    /// `preface` is the harness's, never the human's: only the model reads it.
    Human {
        text: String,
        preface: Option<String>,
    },
    Seed {
        kind: SeedKind,
        text: String,
    },
    Task(AgentMessage),
    Message(AgentMessage),
    Child {
        id: AgentId,
        name: Arc<str>,
        status: Status<FOValue>,
        elapsed: Duration,
    },
    Wakeup {
        text: String,
    },
    Surface {
        done: Option<DoneEvent>,
    },
}

pub enum Command {
    Read(Read),
    Rewrite(Rewrite),
    Model(Pick),
}

impl Command {
    fn verb(&self) -> Verb {
        match self {
            Self::Read(Read::Hatch {
                memory: Memory::Amnemon,
                name,
            }) => Verb::New { name: name.clone() },
            Self::Read(Read::Hatch {
                memory: Memory::Mnemon,
                name,
            }) => Verb::Branch { name: name.clone() },
            Self::Read(Read::Context) => Verb::Context,
            Self::Read(Read::Resources) => Verb::Resources,
            Self::Rewrite(Rewrite::Clear) => Verb::Clear,
            Self::Rewrite(Rewrite::Evict) => Verb::Evict,
            Self::Rewrite(Rewrite::Rewind(turn)) => Verb::Rewind(*turn),
            Self::Rewrite(Rewrite::Close) => Verb::Close,
            Self::Model(_) => Verb::Model,
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(read) => fmt::Display::fmt(read, f),
            Self::Rewrite(rewrite) => fmt::Display::fmt(rewrite, f),
            Self::Model(pick) => write!(f, "/model {}", pick.choice.model),
        }
    }
}

/// Dropping the owner's end takes its desk away.
pub(crate) struct AgentMailbox(AgentAddress);

/// Identity and the one way to address an agent; retaining it never retains the owner.
#[derive(Clone)]
pub struct AgentAddress(Arc<AgentIdentity>);

pub(crate) struct AgentIdentity {
    pub(crate) id: AgentId,
    pub(crate) name: Arc<str>,
    pub(crate) started: Instant,
    pub(crate) parent: Option<AgentAddress>,
    pub(crate) fuel: u32,
    pub(crate) home: ScopeNode,
    pub(crate) admission: Admission,
    pub(crate) returns: bool,
    pub(crate) journal: Recorder,
}

#[derive(Clone)]
pub(crate) struct WeakAgentAddress(Weak<AgentIdentity>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebindMode {
    /// Refuse while a worker or helper runs.
    SpareBusy,
    /// Dismiss every helper, and end the old engine's workers with it.
    DismissAll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebindOutcome {
    /// The new engine is in place, and every prior helper and outgoing engine
    /// retirement was certified.
    Rebound,
    /// Nothing changed: these workers and helpers still run.
    Busy { workers: Vec<String> },
    /// Nothing changed, and the root lives on.
    Failed(String),
    /// The session log refused the new system prompt: nothing was rebound,
    /// and the root ends, as on any log failure.
    LogRefused(String),
    /// Something the root ran could not be certified stopped, so it has
    /// ended unrebound.
    Ended { teardown_failures: Vec<String> },
}

pub(crate) struct RebindRequest {
    pub grants: GrantStack,
    pub cwd: Option<CwdPath>,
    /// The new system template, unrendered; `None` keeps the launch's.
    pub system: Option<String>,
    pub mode: RebindMode,
    pub reply: std::sync::mpsc::SyncSender<RebindOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Free,
    Gated,
    Parent { idle: Duration },
}

/// A gated root's release, as revoking it found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// An unused release was withdrawn: no job opened on it.
    Revoked,
    /// No release was pending; nothing changed.
    Shut,
    /// An input that may open a job is in hand, or a job is open; nothing changed.
    Busy,
}

/// The agent's life has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended(pub AgentId);

impl fmt::Display for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "agent {} has ended", self.0)
    }
}

impl std::error::Error for Ended {}

#[derive(Debug)]
pub enum Refused {
    Ended,
    Resting,
    SelfTarget,
    Failed(Unavailable),
    /// Committed and queued, but stable storage failed; it may already have been read.
    Unsynced(Unavailable),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => f.write_str("the agent has ended; nothing was queued"),
            Self::Resting => f.write_str("the agent is resting; nothing was queued"),
            Self::SelfTarget => f.write_str("an agent cannot message itself; nothing was queued"),
            Self::Failed(why) => write!(f, "no successful queue decision: {why}"),
            Self::Unsynced(why) => write!(
                f,
                "queued and possibly already read, but not synced: {why}; do not automatically resend; inspect or resume the run first"
            ),
        }
    }
}

impl std::error::Error for Refused {}

impl From<Unavailable> for Refused {
    fn from(why: Unavailable) -> Self {
        match why {
            Unavailable::Ended => Self::Ended,
            failure @ Unavailable::Failed(_) => Self::Failed(failure),
        }
    }
}

impl Guard<'_> {
    /// Give a born agent its desk. `initial` is all that is pending for it.
    fn seat(&mut self, identity: &AgentIdentity, initial: Option<(PostId, Input)>) {
        let control = self
            .log
            .control(identity.id)
            .expect("a seated agent is born");
        assert!(
            control.mail().job().is_none(),
            "a mailbox starts without an open job"
        );
        assert!(
            control
                .mail()
                .pending()
                .map(|(id, _)| id)
                .eq(initial.iter().map(|(id, _)| *id)),
            "initial input must fill the pending slot"
        );
        let waiting_for_input = initial.is_none() && control.schedules().is_empty();
        let desk = Desk::new(
            identity.home.clone(),
            initial
                .into_iter()
                .map(|(id, input)| (id, Queued::Input(input)))
                .collect(),
            waiting_for_input,
        );
        assert!(
            self.desks.insert(identity.id, desk).is_none(),
            "one desk per agent"
        );
    }
}

impl AgentMailbox {
    /// The owner's end of a founded or resumed agent; a birth returns its newborn's.
    pub(crate) fn new(identity: AgentIdentity, initial: Option<(PostId, Input)>) -> Self {
        let address = AgentAddress::new(identity);
        // A run whose lock is poisoned refuses every use of a desk.
        if let Ok(mut guard) = address.run().lock() {
            guard.seat(&address.0, initial);
        }
        Self(address)
    }

    pub(crate) fn address(&self) -> &AgentAddress {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn home(&self) -> Scope {
        self.address().home().clone()
    }

    /// Commits `[Withdrawn { pending surfaces }?] + tail` and advances the
    /// generation; `None` once the agent has ended.
    pub(crate) fn fence(
        &self,
        tail: NonEmpty<Presentation>,
    ) -> Result<Option<(Commit, u64)>, Unavailable> {
        let address = self.address();
        let id = address.id();
        let mut guard = address.run().lock()?;
        match guard.owner(id, address.scope_node()) {
            Ok(_) => {}
            Err(Unavailable::Ended) => return Ok(None),
            Err(failure) => return Err(failure),
        }
        let surfaces = NonEmpty::collect(
            guard
                .log
                .control(id)
                .expect("a live agent has its folds")
                .mail()
                .pending()
                .filter_map(|(post, held)| matches!(held.sender, Sender::Surface).then_some(post)),
        );
        let tail = tail.map(Authored::from);
        let rows = match surfaces {
            Some(posts) => rows_of(NonEmpty::one(LocalControl::Withdrawn { posts }), tail),
            None => tail.map(LocalRow::Authored),
        };
        let commit = guard.local(id, rows, None, None)?;
        let desk = guard.desks.get_mut(&id).expect("the owner has its desk");
        desk.generation += 1;
        let generation = desk.generation;
        drop(guard);
        Ok(Some((commit, generation)))
    }

    pub(crate) fn has_input(&self) -> bool {
        let id = self.address().id();
        self.address().run().lock().is_ok_and(|guard| {
            guard.desks.get(&id).is_some_and(|desk| {
                desk.payloads.values().any(|item| {
                    matches!(
                        item,
                        Queued::Input(
                            Input::Human { .. }
                                | Input::Seed { .. }
                                | Input::Task(_)
                                | Input::Message(_)
                                | Input::Child { .. }
                        )
                    )
                })
            })
        })
    }

    pub(crate) fn retire(&self) {
        let desk = self.address().run().unseat(self.address().id());
        drop(desk);
    }
}

/// An open agent has an owner: dropping the end of one cuts its root.
impl Drop for AgentMailbox {
    fn drop(&mut self) {
        let address = self.address();
        let root = address.root();
        if address.run().cut_abandoned(address.id(), root.id()) {
            root.scope_node().cancel(CancelCause::Cancelled);
            address.wake();
        }
        self.retire();
    }
}

impl WeakAgentAddress {
    pub(crate) fn upgrade(&self) -> Option<AgentAddress> {
        self.0.upgrade().map(AgentAddress)
    }
}

impl AgentAddress {
    /// An address with no desk: nobody owns it yet, or ever again.
    pub(crate) fn new(identity: AgentIdentity) -> Self {
        Self(Arc::new(identity))
    }

    fn run(&self) -> &Arc<Run> {
        self.0.journal.run()
    }

    pub(crate) fn id(&self) -> AgentId {
        self.0.id
    }
    pub(crate) fn name(&self) -> &str {
        self.name_arc()
    }
    pub(crate) fn name_arc(&self) -> &Arc<str> {
        &self.0.name
    }
    pub(crate) fn started(&self) -> Instant {
        self.0.started
    }
    pub(crate) fn elapsed(&self) -> Duration {
        self.started().elapsed()
    }
    pub(crate) fn parent(&self) -> Option<&Self> {
        self.0.parent.as_ref()
    }
    fn parent_id(&self) -> Option<AgentId> {
        self.parent().map(Self::id)
    }
    pub(crate) fn fuel(&self) -> u32 {
        self.0.fuel
    }
    pub(crate) fn home(&self) -> &Scope {
        self.scope_node()
    }
    pub(crate) fn scope_node(&self) -> &ScopeNode {
        &self.0.home
    }
    pub(crate) fn root(&self) -> &Self {
        let mut here = self;
        while let Some(parent) = here.parent() {
            here = parent;
        }
        here
    }
    pub(crate) fn descendant(&self, target: &Self) -> Option<Self> {
        let mut above = target.parent();
        while let Some(node) = above {
            if node.id() == self.id() {
                return Some(target.clone());
            }
            above = node.parent();
        }
        None
    }

    /// Read the agent as it stands, under the run lock: `f` must not call back
    /// into the bus.
    pub(crate) fn inspect<T>(&self, f: impl FnOnce(&View<'_>) -> T) -> Result<T, Unavailable> {
        let guard = self.run().lock()?;
        Ok(f(&guard.view(&self.0)?))
    }

    /// Wake the parked owners, to see a scope cancelled outside the lock.
    pub(crate) fn wake(&self) {
        self.run().wake();
    }

    pub(crate) fn weak(&self) -> WeakAgentAddress {
        WeakAgentAddress(Arc::downgrade(&self.0))
    }

    pub(crate) fn ensure_synced(&self, line: u64) -> Result<(), Unavailable> {
        self.run().certify(line)
    }

    pub(crate) fn queued(&self) -> Vec<String> {
        self.listed(true)
    }

    /// The human prompts `recall` would take back, joined as it joins them.
    pub(crate) fn recallable(&self) -> Vec<String> {
        self.listed(false)
    }

    pub(crate) fn is_live(&self) -> bool {
        self.inspect(|view| view.live).unwrap_or(false)
    }

    pub(crate) fn owes(&self) -> bool {
        let Ok(guard) = self.run().lock() else {
            return true;
        };
        guard.view(&self.0).map_or(true, |view| view.owes())
    }

    #[cfg(test)]
    pub(crate) fn queued_posts(&self) -> Vec<PostId> {
        self.run().lock().map_or_else(
            |_| Vec::new(),
            |guard| match guard.view(&self.0) {
                Ok(view) if view.desk.is_some() => {
                    view.mail().pending().map(|(id, _)| id).collect()
                }
                _ => Vec::new(),
            },
        )
    }
}
