//! One agent's address, and the owner's end of it.

use super::desk::{Desk, View};
use super::name::Name;
use super::run::{Guard, Run};
use super::seam::{Emitter, rows_of};
use super::{Read, Rewrite};
use crate::provider::Pick;
use crate::record::{
    AgentId, Authored, Cause, Commit, LocalControl, LocalRow, Memory, NonEmpty, Presentation,
    Sender, Status, Unavailable, Verb,
};
use ral_core::authority::policy::GrantStack;
use ral_core::data::FOValue;
use ral_core::path::CwdPath;
use ral_core::process::{Scope, ScopeNode};
use ral_core::shell::runtime::DoneEvent;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

mod decision;
mod hand;
mod next;
mod ops;
mod queue;

pub(crate) use decision::DismissError;
pub(crate) use hand::{Hand, Then, Unit};
pub(crate) use next::Next;
pub(crate) use ops::{ScheduleBookError, StopAttempt};
pub(crate) use queue::joined;
pub(super) use queue::waiting;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

/// What a pending post cannot say.
#[derive(Clone)]
pub(crate) enum Extra {
    /// A report's helper, as it ended.
    Ended {
        name: Arc<str>,
        outcome: Status<FOValue>,
        elapsed: Duration,
    },
    /// The worker completion a surface post announces.
    Done(DoneEvent),
    Command(Command),
}

#[derive(Clone)]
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

/// Dropping the owner's end takes its desk away, then lets its name go.
pub(crate) struct AgentMailbox {
    address: AgentAddress,
    _name: Name,
}

/// The owner may do all that anyone may.
impl Deref for AgentMailbox {
    type Target = AgentAddress;

    fn deref(&self) -> &AgentAddress {
        &self.address
    }
}

/// Identity and the one way to address an agent; retaining it never retains the owner.
#[derive(Clone)]
pub struct AgentAddress {
    who: Arc<AgentIdentity>,
    run: Arc<Run>,
}

/// What an agent is, fixed before its birth is written.
pub(crate) struct AgentIdentity {
    pub(crate) id: AgentId,
    pub(crate) name: Arc<str>,
    pub(crate) fuel: u32,
    /// Writable only in `bus`, so that no address can end a life by it.
    pub(super) home: ScopeNode,
    pub(crate) answers: Answers,
}

/// Whom an agent answers.
pub(crate) enum Answers {
    Human {
        admission: Admission,
        returns: bool,
    },
    /// A helper: it always returns.
    Parent {
        parent: Arc<AgentIdentity>,
        idle: Duration,
    },
}

impl AgentIdentity {
    /// An agent whose home is a new scope under `above`.
    pub(crate) fn new(
        id: AgentId,
        name: Arc<str>,
        fuel: u32,
        above: &Scope,
        answers: Answers,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            name,
            fuel,
            home: above.child(),
            answers,
        })
    }

    pub(crate) fn home(&self) -> &Scope {
        &self.home
    }

    pub(crate) fn parent(&self) -> Option<&Arc<Self>> {
        match &self.answers {
            Answers::Human { .. } => None,
            Answers::Parent { parent, .. } => Some(parent),
        }
    }

    pub(crate) fn parent_id(&self) -> Option<AgentId> {
        self.parent().map(|parent| parent.id)
    }

    pub(crate) fn returns(&self) -> bool {
        match self.answers {
            Answers::Human { returns, .. } => returns,
            Answers::Parent { .. } => true,
        }
    }

    pub(crate) fn root(&self) -> &Self {
        self.parent().map_or(self, |parent| parent.root())
    }

    pub(crate) fn is_below(&self, above: AgentId) -> bool {
        self.parent()
            .is_some_and(|parent| parent.id == above || parent.is_below(above))
    }
}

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
    /// Give a born agent its desk.
    fn seat(&mut self, identity: &Arc<AgentIdentity>) {
        let waiting_for_input = self.log.control(identity.id).is_some_and(|control| {
            control.mail().pending().next().is_none() && control.schedules().is_empty()
        });
        let desk = Desk::new(Arc::clone(identity), waiting_for_input);
        let _ = self.desks.insert(identity.id, desk);
    }
}

#[cfg(test)]
impl AgentAddress {
    /// A second owner's end, never dropped, for a test whose owner is busy.
    pub(crate) fn as_owner(&self) -> std::mem::ManuallyDrop<AgentMailbox> {
        let name = Name::unregistered(self.run.clone(), self.id(), self.who.name.clone());
        std::mem::ManuallyDrop::new(AgentMailbox {
            address: self.clone(),
            _name: name,
        })
    }
}

#[cfg(test)]
impl Run {
    /// Seat `id`, a root or `parent`'s helper, unless it has a desk.
    pub(super) fn seat_for_test(
        &self,
        id: AgentId,
        name: &str,
        parent: Option<AgentId>,
        home: &ScopeNode,
    ) {
        let identity = |id, name: &str, answers| {
            Arc::new(AgentIdentity {
                id,
                name: name.into(),
                fuel: 0,
                home: home.clone(),
                answers,
            })
        };
        let root = |id, name| {
            let answers = Answers::Human {
                admission: Admission::Free,
                returns: false,
            };
            identity(id, name, answers)
        };
        let who = match parent {
            None => root(id, name),
            Some(parent) => identity(
                id,
                name,
                Answers::Parent {
                    parent: root(parent, "parent"),
                    idle: Duration::MAX,
                },
            ),
        };
        let mut guard = self.lock().expect("run lock intact");
        if !guard.desks.contains_key(&id) {
            guard.seat(&who);
        }
    }
}

impl AgentMailbox {
    /// The owner's end of a founded or resumed agent; a birth returns its newborn's.
    pub(crate) fn new(who: Arc<AgentIdentity>, run: Arc<Run>) -> Self {
        let owner = Self {
            _name: run.hold_name(who.id, &who.name),
            address: AgentAddress::new(who, run),
        };
        // A run whose lock is poisoned refuses every use of a desk.
        if let Ok(mut guard) = owner.run.lock() {
            guard.seat(&owner.who);
        }
        owner
    }

    pub(crate) fn address(&self) -> &AgentAddress {
        &self.address
    }

    /// The handle that writes as this agent.
    pub(crate) fn emitter(&self) -> Emitter {
        Emitter::new(Arc::clone(&self.run), self.id())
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
        let id = self.id();
        let mut guard = self.run().lock()?;
        match guard.desk(id) {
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

    /// Cut this agent's root, if the agent is still open under it.
    pub(crate) fn cut(&self, cause: Cause) {
        self.run().cut_open(self.id(), cause);
    }

    pub(crate) fn retire(&self) {
        let desk = self.run().unseat(self.id());
        drop(desk);
    }
}

/// An open agent has an owner: dropping the end of one cuts its root.
impl Drop for AgentMailbox {
    fn drop(&mut self) {
        self.cut(Cause::Ended);
        self.retire();
    }
}

impl AgentAddress {
    /// An address with no desk: nobody owns it yet, or ever again.
    pub(crate) fn new(who: Arc<AgentIdentity>, run: Arc<Run>) -> Self {
        Self { who, run }
    }

    pub(crate) fn who(&self) -> &Arc<AgentIdentity> {
        &self.who
    }

    pub(crate) fn run(&self) -> &Arc<Run> {
        &self.run
    }

    pub(crate) fn id(&self) -> AgentId {
        self.who.id
    }
    pub(crate) fn name(&self) -> &str {
        &self.who.name
    }
    pub(crate) fn parent(&self) -> Option<&Arc<AgentIdentity>> {
        self.who.parent()
    }
    pub(crate) fn home(&self) -> &Scope {
        self.who.home()
    }

    /// Read the agent as it stands, under the run lock: `f` must not call back
    /// into the bus.
    pub(crate) fn inspect<T>(&self, f: impl FnOnce(&View<'_>) -> T) -> Result<T, Unavailable> {
        let guard = self.run().lock()?;
        Ok(f(&guard.view(&self.who)?))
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

    #[cfg(test)]
    pub(crate) fn queued_posts(&self) -> Vec<crate::record::PostId> {
        self.run().lock().map_or_else(
            |_| Vec::new(),
            |guard| match guard.view(&self.who) {
                Ok(view) if view.desk.is_some() => {
                    view.mail().pending().map(|(id, _)| id).collect()
                }
                _ => Vec::new(),
            },
        )
    }
}
