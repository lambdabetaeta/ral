//! One agent's address, and the owner's end of it.

use super::emitter::{Emitter, rows_of};
use super::live_agent::{LiveAgent, View};
use super::name::NameReservation;
use super::run::{Guard, Run};
use super::{ContextRead, ContextRewrite};
use crate::failure::DecodeRefusal;
use crate::provider::Pick;
use crate::record::{
    AgentId, Authored, Cause, Commit, FolderChange, LocalControl, LocalRow, Memory, NonEmpty,
    Sender, SideRow, Status, Unavailable, Verb,
};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::fact::{DecodeCause, DecodeFailure};
use ral_core::process::{Scope, ScopeNode};
use ral_core::shell::runtime::DoneEvent;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

mod decision;
mod next;
mod offered;
mod ops;
mod queue;

pub(crate) use decision::DismissError;
pub(crate) use next::Next;
pub(crate) use offered::{FollowUp, OfferedItem, OfferedItems};
pub(crate) use ops::{ScheduleBookError, StopAttempt};
pub(super) use queue::waiting;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

/// How long something is kept with nothing to do: written `5m`, `48h`, `7d` or `never`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IdleLimit {
    After(Duration),
    Never,
}

impl Datum for IdleLimit {
    fn encode(self) -> FOValue {
        self.to_string().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        (String::decode(v)?.parse())
            .map_err(|why| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::IdleLimit(why))))
    }
}

/// This supplements the text of a pending post.
#[derive(Clone)]
pub(crate) enum PostDetail {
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
    ContextRead(ContextRead),
    ContextRewrite(ContextRewrite),
    Model(Pick),
    Folder(FolderChange),
}

impl Command {
    fn verb(&self) -> Verb {
        match self {
            Self::ContextRead(ContextRead::Open {
                memory: Memory::Amnemon,
                name,
            }) => Verb::New { name: name.clone() },
            Self::ContextRead(ContextRead::Open {
                memory: Memory::Mnemon,
                name,
            }) => Verb::Branch { name: name.clone() },
            Self::ContextRead(ContextRead::Context) => Verb::Context,
            Self::ContextRead(ContextRead::Resources) => Verb::Resources,
            Self::ContextRewrite(ContextRewrite::Clear) => Verb::Clear,
            Self::ContextRewrite(ContextRewrite::Rewind(turn)) => Verb::Rewind(*turn),
            Self::ContextRewrite(ContextRewrite::Close) => Verb::Close,
            Self::Model(_) => Verb::Model,
            Self::Folder(change) => Verb::Folder(change.clone()),
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextRead(read) => fmt::Display::fmt(read, f),
            Self::ContextRewrite(rewrite) => fmt::Display::fmt(rewrite, f),
            Self::Model(pick) => write!(f, "/model {}", pick.choice.model),
            Self::Folder(change) => change.fmt(f),
        }
    }
}

/// Dropping the mailbox removes the agent's live state, then releases its name.
pub(crate) struct AgentMailbox {
    address: AgentAddress,
    _name: NameReservation,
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

/// The agent's identity is fixed before its birth is written.
pub(crate) struct AgentIdentity {
    pub(crate) id: AgentId,
    pub(crate) name: Arc<str>,
    pub(crate) fuel: u32,
    /// Writable only in `bus`, so that no address can end a life by it.
    pub(super) home: ScopeNode,
    pub(crate) reports_to: ReportsTo,
}

/// This specifies whom the agent reports to.
pub(crate) enum ReportsTo {
    Human {
        returns: bool,
    },
    /// A helper: it always returns.
    Parent {
        parent: Arc<AgentIdentity>,
        idle: IdleLimit,
        /// Events started it.
        woken: bool,
    },
}

impl AgentIdentity {
    /// An agent whose home is a new scope under `above`.
    pub(crate) fn new(
        id: AgentId,
        name: Arc<str>,
        fuel: u32,
        above: &Scope,
        reports_to: ReportsTo,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            name,
            fuel,
            home: above.child(),
            reports_to,
        })
    }

    pub(crate) fn home(&self) -> &Scope {
        &self.home
    }

    pub(crate) fn parent(&self) -> Option<&Arc<Self>> {
        match &self.reports_to {
            ReportsTo::Human { .. } => None,
            ReportsTo::Parent { parent, .. } => Some(parent),
        }
    }

    pub(crate) fn parent_id(&self) -> Option<AgentId> {
        self.parent().map(|parent| parent.id)
    }

    pub(crate) fn returns(&self) -> bool {
        match self.reports_to {
            ReportsTo::Human { returns } => returns,
            ReportsTo::Parent { .. } => true,
        }
    }

    pub(crate) fn woken(&self) -> bool {
        matches!(self.reports_to, ReportsTo::Parent { woken: true, .. })
    }

    pub(crate) fn root(&self) -> &Self {
        self.parent().map_or(self, |parent| parent.root())
    }

    pub(crate) fn is_below(&self, above: AgentId) -> bool {
        self.parent()
            .is_some_and(|parent| parent.id == above || parent.is_below(above))
    }
}

#[derive(Debug)]
pub enum Refused {
    Ended,
    Resting,
    SelfTarget,
    Failed(Unavailable),
    /// Committed and queued, but stable storage failed; it may already have been read.
    Unsynced(Unavailable),
}

impl From<Unavailable> for Refused {
    fn from(why: Unavailable) -> Self {
        match why {
            Unavailable::Ended => Self::Ended,
            failure @ Unavailable::Failed(_) => Self::Failed(failure),
        }
    }
}

impl Guard<'_> {
    /// Install the newborn's live state.
    fn seat(&mut self, identity: &Arc<AgentIdentity>) {
        let live = LiveAgent::new(Arc::clone(identity));
        let _ = self.live_agents.insert(identity.id, live);
    }
}

#[cfg(test)]
impl AgentAddress {
    /// A second owner's end, never dropped, for a test whose owner is busy.
    pub(crate) fn as_owner(&self) -> std::mem::ManuallyDrop<AgentMailbox> {
        let name =
            NameReservation::unregistered(self.run.clone(), self.id(), self.who.name.clone());
        std::mem::ManuallyDrop::new(AgentMailbox {
            address: self.clone(),
            _name: name,
        })
    }
}

#[cfg(test)]
impl Run {
    /// Install live state for `id`, a root or `parent`'s helper, if absent.
    pub(super) fn seat_for_test(
        &self,
        id: AgentId,
        name: &str,
        parent: Option<AgentId>,
        home: &ScopeNode,
    ) {
        let identity = |id, name: &str, reports_to| {
            Arc::new(AgentIdentity {
                id,
                name: name.into(),
                fuel: 0,
                home: home.clone(),
                reports_to,
            })
        };
        let root = |id, name| {
            let reports_to = ReportsTo::Human { returns: false };
            identity(id, name, reports_to)
        };
        let who = match parent {
            None => root(id, name),
            Some(parent) => identity(
                id,
                name,
                ReportsTo::Parent {
                    parent: root(parent, "parent"),
                    idle: IdleLimit::Never,
                    woken: false,
                },
            ),
        };
        let mut guard = self.lock().expect("run lock intact");
        if !guard.live_agents.contains_key(&id) {
            guard.seat(&who);
        }
    }
}

impl AgentMailbox {
    /// The owner's end of a started or resumed agent; a birth returns its newborn's.
    pub(crate) fn new(who: Arc<AgentIdentity>, run: Arc<Run>) -> Self {
        let owner = Self {
            _name: run.hold_name(who.id, &who.name),
            address: AgentAddress::new(who, run),
        };
        // A poisoned run lock prevents access to the live state.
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
        tail: NonEmpty<SideRow>,
    ) -> Result<Option<(Commit, u64)>, Unavailable> {
        let id = self.id();
        let mut guard = self.run().lock()?;
        if guard.living(id)?.is_none() {
            return Ok(None);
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
        let live = guard
            .live_agents
            .get_mut(&id)
            .expect("the owner has live state");
        live.generation += 1;
        let generation = live.generation;
        drop(guard);
        Ok(Some((commit, generation)))
    }

    /// Cut this agent's root, if the agent is still open under it.
    pub(crate) fn cut(&self, cause: Cause) {
        self.run().cut_open(self.id(), cause);
    }

    pub(crate) fn retire(&self) {
        let live = self.run().unseat(self.id());
        drop(live);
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
    /// The address has no live state before ownership begins or after it ends.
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

    pub(crate) fn is_live(&self) -> bool {
        self.inspect(|view| view.live).unwrap_or(false)
    }

    /// Whether it is over, or [`AgentMailbox::expire`] would end it.
    #[cfg(test)]
    pub(crate) fn rests(&self) -> bool {
        let rests = self.run().lock().and_then(|guard| {
            let living = guard.living(self.id())?;
            Ok(living.is_none_or(|live| !guard.is_busy(live)))
        });
        rests.expect("the run goes on")
    }

    #[cfg(test)]
    pub(crate) fn queued_posts(&self) -> Vec<crate::record::PostId> {
        self.run().lock().map_or_else(
            |_| Vec::new(),
            |guard| match guard.view(&self.who) {
                Ok(view) if view.live_agent.is_some() => {
                    view.mail().pending().map(|(id, _)| id).collect()
                }
                _ => Vec::new(),
            },
        )
    }
}
