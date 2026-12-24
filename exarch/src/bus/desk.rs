//! The volatile part of one living agent, and a borrowed view of the whole of it.

use super::Lease;
use super::mailbox::{AgentIdentity, Extra, RebindRequest, waiting};
use super::post::{ScheduleId, Source};
use crate::provider::Selected;
use crate::record::{
    AgentId, ControlState, Log, Mail, Model, Node, Pins, PostId, Schedules, Sender, Status,
};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, ScopeNode};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent loop observations and stop/release marks, not a shared phase"
)]
pub(super) struct Desk {
    /// The pending posts a `Hand` holds.
    pub(super) lent: BTreeSet<PostId>,
    /// Of pending posts, what each cannot say.
    pub(super) extras: BTreeMap<PostId, Extra>,
    /// Of pending surface posts, what each weighs; `None` for the one that says some were dropped.
    pub(super) surfaced: BTreeMap<PostId, Option<usize>>,
    /// Helpers whose threads have ended.
    pub(super) joins: VecDeque<AgentId>,
    pub(super) who: Arc<AgentIdentity>,
    /// The feed has its birth, and takes its lines.
    pub(super) attached: bool,
    /// The exchange of an input in hand.
    pub(super) exchange: Option<ScopeNode>,
    /// That exchange is exarch's own, and ends for whoever comes.
    pub(super) yields: bool,
    pub(super) rung: BTreeMap<String, ScheduleId>,
    pub(super) rebind: Option<RebindRequest>,
    pub(super) generation: u64,
    /// Held from taking up an item until the owner asks for the next.
    pub(super) active: bool,
    pub(super) stopped: bool,
    pub(super) released: bool,
    pub(super) waiting_for_input: bool,
    /// When a rest is to end by itself.
    pub(super) wake: Option<Instant>,
    pub(super) since: Instant,
    started: Instant,
    pub(super) last_exchange: Option<Instant>,
}

impl Desk {
    pub(super) fn new(who: Arc<AgentIdentity>, waiting_for_input: bool) -> Self {
        Self {
            lent: BTreeSet::new(),
            extras: BTreeMap::new(),
            surfaced: BTreeMap::new(),
            joins: VecDeque::new(),
            who,
            attached: false,
            exchange: None,
            yields: false,
            rung: BTreeMap::new(),
            rebind: None,
            generation: 0,
            active: false,
            stopped: false,
            released: false,
            waiting_for_input,
            wake: None,
            since: Instant::now(),
            started: Instant::now(),
            last_exchange: None,
        }
    }

    /// A stop was of the job before, and a release is for one job.
    pub(super) fn job_opened(&mut self) {
        self.stopped = false;
        self.released = false;
    }

    /// Work is in hand, under `exchange` if it is one.
    pub(super) fn begin(&mut self, exchange: Option<&Lease>) {
        self.exchange = exchange.map(Lease::node);
        self.yields = false;
        self.active = true;
        self.waiting_for_input = false;
    }

    pub(super) fn interrupt(&mut self) {
        self.stopped = true;
        if let Some(exchange) = &self.exchange {
            exchange.cancel(CancelCause::Interrupted);
        }
    }

    /// A post has come; all but a command open an exchange.
    pub(super) fn arrived(&mut self, sender: &Sender) {
        self.waiting_for_input = false;
        if self.yields
            && !matches!(sender, Sender::Command(_))
            && let Some(exchange) = &self.exchange
        {
            exchange.cancel(CancelCause::Cancelled);
        }
    }

    pub(super) fn exchange_cancelled(&self) -> bool {
        self.exchange
            .as_ref()
            .is_some_and(|exchange| exchange.is_cancelled())
    }
}

/// One agent as it stands: its place in the run, its folds and, while its
/// owner lives, its desk.
pub(crate) struct View<'a> {
    pub(super) log: &'a Log,
    pub(super) who: &'a Arc<AgentIdentity>,
    pub(super) node: &'a Node,
    pub(super) control: &'a ControlState,
    pub(super) desk: Option<&'a Desk>,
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
    pub(crate) fn pins(&self) -> &'a Pins {
        self.control.pins()
    }
    pub(crate) fn model(&self) -> &'a Model {
        self.control.model()
    }
    /// Since its birth; zero once it has no desk.
    pub(crate) fn elapsed(&self) -> Duration {
        self.desk
            .map_or(Duration::ZERO, |desk| desk.started.elapsed())
    }
    pub(crate) fn generation(&self) -> u64 {
        self.desk.map_or(0, |desk| desk.generation)
    }
    pub(crate) fn is_live(&self) -> bool {
        self.live
    }
    /// Whether this agent must still `reply`: a helper to its parent, a returning
    /// root to its launch.
    pub(crate) fn owes(&self) -> bool {
        let mail = self.mail();
        self.who.returns() && (mail.answering() || mail.owes(self.node.lineage.parent()))
    }
    /// Whether a helper owes this agent a reply.
    pub(crate) fn waits(&self) -> bool {
        self.log.waits(self.who.id)
    }
    pub(crate) fn has_input(&self) -> bool {
        self.desk.is_some_and(|desk| {
            waiting(self.mail(), desk).any(|(_, post)| {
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
    pub(crate) fn reply_pending(&self) -> bool {
        self.owes() || (self.report().is_none() && self.mail().job().is_some())
    }
    pub(crate) fn waiting_for_input(&self) -> bool {
        self.desk.is_some_and(|desk| desk.waiting_for_input)
    }
    /// Whether the owner has an item in hand.
    pub(crate) fn active(&self) -> bool {
        self.desk.is_some_and(|desk| desk.active)
    }
    pub(crate) fn rest_since(&self) -> Option<Instant> {
        self.desk
            .filter(|_| self.mail().job().is_none())
            .map(|desk| desk.since)
    }
    pub(crate) fn last_exchange(&self) -> Option<Instant> {
        self.desk.and_then(|desk| desk.last_exchange)
    }
    pub(crate) fn selected(&self) -> &Selected {
        self.model().selected()
    }
    pub(crate) fn report(&self) -> Option<&Status<FOValue>> {
        self.status_at().map(|(_, status)| status)
    }
    pub(crate) fn status_at(&self) -> Option<(u64, &Status<FOValue>)> {
        self.mail().status().map(|(line, status)| (*line, status))
    }
}
