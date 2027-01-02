//! The volatile part of one living agent, and a borrowed view of the whole of it.

use super::mailbox::{AgentIdentity, PostDetail, waiting};
use super::post::Source;
use crate::provider::ModelSelection;
use crate::record::{
    AgentId, Brief, ControlState, Listening, Log, Mail, Model, Node, Pins, PostId, Schedules,
    Sender, Status,
};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, ScopeNode};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the owner has in hand, and the scope that stops it.
pub(super) enum InHand {
    Exchange(ScopeNode),
    Command(ScopeNode),
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent loop observations and marks, not a shared phase"
)]
pub(super) struct LiveAgent {
    /// The pending posts a `OfferedItems` holds.
    pub(super) offered_posts: BTreeSet<PostId>,
    /// Of pending posts, what each cannot say.
    pub(super) extras: BTreeMap<PostId, PostDetail>,
    /// Of pending surface posts, what each weighs; `None` for the one that says endings are cut.
    pub(super) surfaced: BTreeMap<PostId, Option<usize>>,
    /// The line of the last row that a worker surfaced, and what was owed a sync before it.
    pub(super) loose: Option<(u64, u64)>,
    /// The helpers that scripts of its shell wait for, one entry a wait.
    pub(super) awaited: Vec<AgentId>,
    /// Helpers whose threads have ended.
    pub(super) joins: VecDeque<AgentId>,
    pub(super) who: Arc<AgentIdentity>,
    /// Its birth is told.
    pub(super) attached: bool,
    pub(super) in_hand: Option<InHand>,
    /// The exchange in hand is exarch's own, and ends for whoever comes.
    pub(super) yields: bool,
    /// A blown fuse: it is given no events, and its bookings wait.
    pub(super) held: bool,
    pub(super) generation: u64,
    /// Held from taking up an item until the owner asks for the next.
    pub(super) active: bool,
    /// It has a change of folders in hand: nobody else takes up an item.
    pub(super) bars: bool,
    /// Its shell had a command running in the background when last looked at: maybe no longer.
    pub(super) background: bool,
    /// Its owner is to look again.
    pub(super) look: bool,
    /// It was dismissed, and its owner is still to end its shell: until then nothing of it may act.
    pub(super) shell_ends: bool,
    /// When quiescence is to end by itself.
    pub(super) wake: Option<Instant>,
    /// When it quiesced last.
    pub(super) since: Instant,
    /// When its idle limit was last held by anything but its own work: a command in its shell, or
    /// a helper that has closed.
    pub(super) used: Instant,
    started: Instant,
}

impl LiveAgent {
    /// The line through which the owner is to certify, `last` being the newest that touched it:
    /// a row that a worker surfaced asks for no sync of its own.
    pub(super) fn owed(&self, last: u64) -> u64 {
        match self.loose {
            Some((row, before)) if row == last => before,
            _ => last,
        }
    }

    pub(super) fn new(who: Arc<AgentIdentity>) -> Self {
        Self {
            offered_posts: BTreeSet::new(),
            extras: BTreeMap::new(),
            surfaced: BTreeMap::new(),
            loose: None,
            awaited: Vec::new(),
            joins: VecDeque::new(),
            who,
            attached: false,
            in_hand: None,
            yields: false,
            held: false,
            generation: 0,
            active: false,
            bars: false,
            background: false,
            look: false,
            shell_ends: false,
            wake: None,
            since: Instant::now(),
            used: Instant::now(),
            started: Instant::now(),
        }
    }

    /// Move on to the next shell, which knows nothing of the IDs in the endings still to be told.
    pub(super) fn change_shell(&mut self) -> u64 {
        for extra in self.extras.values_mut() {
            *extra = PostDetail::Ended(extra.row());
        }
        self.generation += 1;
        self.generation
    }

    pub(super) fn begin(&mut self, in_hand: InHand) {
        self.in_hand = Some(in_hand);
        self.yields = false;
        self.active = true;
    }

    /// Cancel what is in hand.
    pub(super) fn strike(&self) {
        if let Some(InHand::Exchange(scope) | InHand::Command(scope)) = &self.in_hand {
            scope.cancel(CancelCause::Interrupted);
        }
    }

    /// As its dismissal is written: strike it, and mark that its shell is to end.
    pub(super) fn dismiss(&mut self) {
        self.strike();
        self.shell_ends = true;
        let _ = self.change_shell();
        self.since = Instant::now();
    }

    /// Whether a script has what this post tells: an agent that returns is told it too.
    pub(super) fn is_spared(&self, sender: &Sender) -> bool {
        matches!(sender, Sender::Report { child } if self.awaited.contains(child))
            && !self.who.returns()
    }

    /// A post has come; all but a command open an exchange.
    pub(super) fn arrived(&self, sender: &Sender) {
        if self.yields
            && !matches!(sender, Sender::Command(_))
            && !self.is_spared(sender)
            && let Some(InHand::Exchange(exchange)) = &self.in_hand
        {
            exchange.cancel(CancelCause::Cancelled);
        }
    }

    pub(super) fn exchange_cancelled(&self) -> bool {
        matches!(&self.in_hand, Some(InHand::Exchange(exchange)) if exchange.is_cancelled())
    }
}

/// This borrows the agent's recorded state and any remaining live state.
pub(crate) struct View<'a> {
    pub(super) log: &'a Log,
    pub(super) who: &'a Arc<AgentIdentity>,
    pub(super) node: &'a Node,
    pub(super) control: &'a ControlState,
    pub(super) live_agent: Option<&'a LiveAgent>,
    pub(super) live: bool,
}

impl<'a> View<'a> {
    pub(crate) fn who(&self) -> &'a Arc<AgentIdentity> {
        self.who
    }
    pub(crate) fn mail(&self) -> &'a Mail {
        self.control.mail()
    }
    pub(crate) fn schedules(&self) -> &'a Schedules {
        self.control.schedules()
    }
    pub(crate) fn listening(&self) -> Option<&'a Listening> {
        self.control.listening()
    }
    pub(crate) fn pins(&self) -> &'a Pins {
        self.control.pins()
    }
    pub(crate) fn brief(&self) -> Option<&'a Arc<Brief>> {
        self.log.brief()
    }
    pub(crate) fn model(&self) -> &'a Model {
        self.control.model()
    }
    /// Time since birth, or zero if the live state has been removed.
    pub(crate) fn elapsed(&self) -> Duration {
        self.live_agent
            .map_or(Duration::ZERO, |live| live.started.elapsed())
    }
    pub(crate) fn generation(&self) -> u64 {
        self.live_agent.map_or(0, |live| live.generation)
    }
    pub(crate) fn is_live(&self) -> bool {
        self.live
    }
    /// Whether this agent must still `reply`: a helper to its parent, a returning
    /// root to its launch.
    pub(crate) fn owes(&self) -> bool {
        let mail = self.mail();
        self.who.returns() && (mail.answering().is_some() || mail.owes(self.node.lineage.parent()))
    }
    /// Whether a helper owes this agent a reply.
    pub(crate) fn waits(&self) -> bool {
        self.log.waits(self.who.id)
    }
    pub(crate) fn has_dismissed_helper(&self) -> bool {
        let me = self.who.id;
        self.log.subtree(me).into_iter().any(|id| {
            let parent = self.log.node(id).and_then(|node| node.lineage.parent());
            parent == Some(me)
                && (self.log.control(id)).is_some_and(|control| control.mail().is_dismissed())
        })
    }
    pub(crate) fn has_input(&self) -> bool {
        self.live_agent.is_some_and(|live| {
            waiting(self.mail(), live).any(|(_, post)| {
                matches!(
                    Source::of(&post.sender),
                    Source::User | Source::Agent | Source::Message
                )
            })
        })
    }
    pub(crate) fn working(&self) -> bool {
        self.owes() || self.mail().job().is_some()
    }
    /// Whether a blown fuse holds its bookings, until a person speaks or `/clear`.
    pub(crate) fn held(&self) -> bool {
        self.live_agent.is_some_and(|live| live.held)
    }
    /// Whether it was dismissed, and its shell is still to end.
    pub(crate) fn shell_ends(&self) -> bool {
        self.live_agent.is_some_and(|live| live.shell_ends)
    }
    /// Whether the owner has an item in hand.
    pub(crate) fn active(&self) -> bool {
        self.live_agent.is_some_and(|live| live.active)
    }
    /// Whether anything may run in its shell.
    pub(crate) fn may_run(&self) -> bool {
        (self.live_agent).is_some_and(|live| live.active || live.background)
    }
    pub(crate) fn quiesced_since(&self) -> Option<Instant> {
        self.live_agent
            .filter(|_| self.mail().job().is_none())
            .map(|live| live.since)
    }
    /// Whether it has quiesced while something runs in its shell.
    pub(crate) fn background(&self) -> bool {
        self.quiesced_since().is_some() && self.live_agent.is_some_and(|live| live.background)
    }
    pub(crate) fn selected(&self) -> &ModelSelection {
        self.model().selected()
    }
    pub(crate) fn report(&self) -> Option<&Status<FOValue>> {
        self.status_at().map(|(_, status)| status)
    }
    pub(crate) fn status_at(&self) -> Option<(u64, &Status<FOValue>)> {
        self.mail().status().map(|(line, status)| (*line, status))
    }
}
