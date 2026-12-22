//! The volatile part of one living agent, and a borrowed view of the whole of it.

use super::mailbox::{Command, Input, RebindRequest};
use super::post::ScheduleId;
use crate::provider::Selected;
use crate::record::{AgentId, ControlState, Mail, Model, Node, PostId, Schedules, Status};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, ScopeNode};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

pub(super) enum Queued {
    Input(Input),
    Command(Command),
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent loop observations and stop/release marks, not a shared phase"
)]
pub(super) struct Desk {
    /// Payloads of the posts not in a hand, by post.
    pub(super) payloads: BTreeMap<PostId, Queued>,
    /// Helpers whose threads have ended.
    pub(super) joins: VecDeque<AgentId>,
    pub(super) home: ScopeNode,
    /// The exchange of an input in hand.
    pub(super) exchange: Option<ScopeNode>,
    pub(super) rung: BTreeMap<String, ScheduleId>,
    pub(super) rebind: Option<RebindRequest>,
    pub(super) generation: u64,
    /// Held from taking up an item until the owner asks for the next.
    pub(super) active: bool,
    pub(super) stopped: bool,
    pub(super) released: bool,
    pub(super) busy: bool,
    pub(super) waiting_for_input: bool,
    pub(super) since: Instant,
    pub(super) last_exchange: Option<Instant>,
}

impl Desk {
    pub(super) fn new(
        home: ScopeNode,
        payloads: BTreeMap<PostId, Queued>,
        waiting_for_input: bool,
    ) -> Self {
        Self {
            payloads,
            joins: VecDeque::new(),
            home,
            exchange: None,
            rung: BTreeMap::new(),
            rebind: None,
            generation: 0,
            active: false,
            stopped: false,
            released: false,
            busy: false,
            waiting_for_input,
            since: Instant::now(),
            last_exchange: None,
        }
    }

    pub(super) fn enqueue(&mut self, post: PostId, item: Queued) {
        let _ = self.payloads.insert(post, item);
        self.waiting_for_input = false;
    }

    pub(super) fn interrupt(&mut self) {
        self.stopped = true;
        if let Some(exchange) = &self.exchange {
            exchange.cancel(CancelCause::Interrupted);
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
    pub(super) node: &'a Node,
    pub(super) control: &'a ControlState,
    pub(super) desk: Option<&'a Desk>,
    pub(super) live: bool,
}

impl<'a> View<'a> {
    pub(crate) fn mail(&self) -> &'a Mail {
        self.control.mail()
    }
    pub(crate) fn schedules(&self) -> &'a Schedules {
        self.control.schedules()
    }
    pub(crate) fn model(&self) -> &'a Model {
        self.control.model()
    }
    pub(crate) fn generation(&self) -> u64 {
        self.desk.map_or(0, |desk| desk.generation)
    }
    pub(crate) fn is_live(&self) -> bool {
        self.live
    }
    pub(crate) fn owes(&self) -> bool {
        self.mail().owes(self.node.lineage.parent())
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
    pub(crate) fn busy(&self) -> bool {
        self.desk.is_some_and(|desk| desk.busy)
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
