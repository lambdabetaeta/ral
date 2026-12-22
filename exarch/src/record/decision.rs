//! The lines of a run log: a [`Decision`], which may cross agents, and one
//! agent's own rows. [`Line::apply`] checks a line against the state before it
//! and steps the folds; [`Line::project`] is what a reader sees. No I/O, and no
//! mutation of the pre-state.

use super::context::Context;
use super::forest::{End, ForestDelta, Node};
use super::{
    AgentId, Cause, Control, ControlState, Forest, Inherited, Life, Lineage, LocalRow, Mail,
    NonEmpty, Post, PostId, Presentation, Record, Schedule, ScheduleOrigin, SeedKind, Sender, Seq,
    Started, Status, Transcript, Verb,
};
use genai::chat::{ChatMessage, ChatRole};
use ral_core::data::FOValue;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, iter};

#[derive(Debug)]
pub struct Refusal {
    pub line: u64,
    pub slot: usize,
    pub reason: String,
}

impl Refusal {
    pub(super) fn at(seq: Seq, reason: impl Into<String>) -> Self {
        Self {
            line: seq.commit(),
            slot: seq.index(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "refused line {}, slot {}: {}",
            self.line, self.slot, self.reason
        )
    }
}

impl std::error::Error for Refusal {}

/// One physical line: an act of the run, or rows one agent writes alone.
#[derive(Clone, Debug)]
pub(crate) enum Line {
    Decision(Decision),
    Local {
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
    },
}

/// One act of the run. `closed` holds the proper open descendants of the
/// closing agent, deepest first.
#[derive(Clone, Debug)]
pub(crate) enum Decision {
    Found {
        started: Started,
        system: String,
    },
    Spawn {
        child: AgentId,
        started: Started,
        task: String,
        inherited: Option<Inherited>,
        system: String,
        rows: Vec<Presentation>,
    },
    Hatch {
        child: AgentId,
        started: Started,
        command: PostId,
        inherited: Option<Inherited>,
        system: String,
        rows: Vec<Presentation>,
    },
    Message {
        actor: AgentId,
        target: AgentId,
        text: String,
        rows: Vec<Presentation>,
    },
    /// A payment, or a root's reply. `report` is the parent owed and what it is told.
    Pay {
        agent: AgentId,
        status: Status<FOValue>,
        report: Option<(AgentId, String)>,
    },
    Close {
        target: AgentId,
        closed: Vec<AgentId>,
        taken: Option<PostId>,
        withdrawn: Vec<PostId>,
        failed: Option<Cause>,
        report: Option<(AgentId, String)>,
    },
    Dismiss {
        actor: AgentId,
        helper: AgentId,
        closed: Vec<AgentId>,
        rows: Vec<Presentation>,
    },
    Clear {
        owner: AgentId,
        command: PostId,
        closed: Vec<AgentId>,
        withdrawn: Vec<PostId>,
    },
    Rebind {
        owner: AgentId,
        system: String,
        closed: Vec<AgentId>,
        withdrawn: Vec<PostId>,
    },
    Fire {
        agent: AgentId,
        label: String,
        booking: u64,
        next_unix_ms: Option<u64>,
        wakeup: Option<(ScheduleOrigin, String)>,
    },
    Stage(NonEmpty<(AgentId, SeedKind, String)>),
    Open {
        agent: AgentId,
        turn: u64,
        interrupted: bool,
        imported: Vec<PostId>,
        discarded: Vec<PostId>,
        reserved: Option<PostId>,
        note: ChatMessage,
        rows: Vec<Presentation>,
        /// A helper's owed reply, paid `Failed(Restarted)`.
        report: Option<(AgentId, String)>,
    },
}

impl Line {
    /// The agents the line names; the rest of its participants follow from the pre-state.
    pub(crate) fn agents(&self) -> Vec<AgentId> {
        match self {
            Self::Local { agent, .. } => vec![*agent],
            Self::Decision(decision) => decision.agents(),
        }
    }

    /// The agent born on this line, whose transcript rows open its context.
    pub(crate) fn newborn(&self) -> Option<AgentId> {
        let Self::Decision(decision) = self else {
            return None;
        };
        match decision {
            Decision::Found { .. } => Some(AgentId::new(0)),
            Decision::Spawn { child, .. } | Decision::Hatch { child, .. } => Some(*child),
            Decision::Message { .. }
            | Decision::Pay { .. }
            | Decision::Close { .. }
            | Decision::Dismiss { .. }
            | Decision::Clear { .. }
            | Decision::Rebind { .. }
            | Decision::Fire { .. }
            | Decision::Stage(_)
            | Decision::Open { .. } => None,
        }
    }

    /// The agent whose transcript pre-state the line needs, if any.
    pub(crate) fn context_agent(&self) -> Option<AgentId> {
        match self {
            Self::Local { agent, rows } => rows
                .iter()
                .any(|row| matches!(row, LocalRow::Authored(super::Authored::Transcript(_))))
                .then_some(*agent),
            Self::Decision(decision) => decision.context_agent(),
        }
    }

    /// What each agent's readers see, in physical order: the `k`-th row takes slot `k`.
    pub(crate) fn project(&self) -> Vec<(AgentId, Record)> {
        match self {
            Self::Local { agent, rows } => rows
                .iter()
                .map(|row| (*agent, Record::from(row.clone())))
                .collect(),
            Self::Decision(decision) => decision.project(),
        }
    }

    /// Check the line against `pre`, field by field, and step the folds it
    /// touches on copies. The transcript rows are the context's to check.
    ///
    /// # Errors
    /// Names the line and what about it the pre-state does not allow.
    pub(crate) fn apply(&self, pre: &Pre<'_>) -> Result<Stepped, Refusal> {
        if matches!(self, Self::Decision(Decision::Found { .. })) != (pre.number == 1) {
            return Err(pre.refuse("line 1, and only line 1, founds the run"));
        }
        let mut stepped = Stepped::default();
        match self {
            Self::Local { agent, rows } => stepped.local(pre, *agent, rows)?,
            Self::Decision(decision) => stepped.decide(pre, decision)?,
        }
        Ok(stepped)
    }
}

impl Decision {
    fn agents(&self) -> Vec<AgentId> {
        match self {
            Self::Found { .. } => vec![AgentId::new(0)],
            Self::Spawn { child, started, .. } | Self::Hatch { child, started, .. } => {
                [Some(*child), started.lineage.actor()]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            Self::Message { actor, target, .. } => vec![*actor, *target],
            Self::Pay { agent, .. } | Self::Fire { agent, .. } | Self::Open { agent, .. } => {
                vec![*agent]
            }
            Self::Close { target, .. } => vec![*target],
            Self::Dismiss { actor, helper, .. } => vec![*actor, *helper],
            Self::Clear { owner, .. } | Self::Rebind { owner, .. } => vec![*owner],
            Self::Stage(seeds) => seeds.iter().map(|(agent, _, _)| *agent).collect(),
        }
    }

    /// The actor of a birth that inherits, or the agent of a clear, rebind or
    /// opening. Every other transcript row of a decision opens a fresh agent's.
    fn context_agent(&self) -> Option<AgentId> {
        match self {
            Self::Spawn {
                started,
                inherited: Some(_),
                ..
            }
            | Self::Hatch {
                started,
                inherited: Some(_),
                ..
            } => started.lineage.actor(),
            Self::Clear { owner: agent, .. }
            | Self::Rebind { owner: agent, .. }
            | Self::Open { agent, .. } => Some(*agent),
            Self::Found { .. }
            | Self::Spawn { .. }
            | Self::Hatch { .. }
            | Self::Message { .. }
            | Self::Pay { .. }
            | Self::Close { .. }
            | Self::Dismiss { .. }
            | Self::Fire { .. }
            | Self::Stage(_) => None,
        }
    }

    fn project(&self) -> Vec<(AgentId, Record)> {
        match self {
            Self::Found { started, system } => vec![
                (
                    AgentId::new(0),
                    Control::SessionStarted(started.clone()).into(),
                ),
                (AgentId::new(0), system_row(system)),
            ],
            Self::Spawn {
                child,
                started,
                task,
                inherited,
                system,
                rows,
            } => {
                let parent = started.lineage.parent();
                let task = parent
                    .map(|parent| (*child, posted(Sender::Agent { from: parent }, task.clone())));
                parent
                    .into_iter()
                    .flat_map(|parent| part(parent, rows.iter().cloned()))
                    .chain([(*child, Control::SessionStarted(started.clone()).into())])
                    .chain(task)
                    .chain(born_rows(*child, inherited.as_ref(), system))
                    .collect()
            }
            Self::Hatch {
                child,
                started,
                command,
                inherited,
                system,
                rows,
            } => started
                .lineage
                .actor()
                .into_iter()
                .flat_map(|actor| {
                    std::iter::once((actor, taken(*command)))
                        .chain(part(actor, rows.iter().cloned()))
                })
                .chain([(*child, Control::SessionStarted(started.clone()).into())])
                .chain(born_rows(*child, inherited.as_ref(), system))
                .collect(),
            Self::Message {
                actor,
                target,
                text,
                rows,
            } => part(*actor, rows.iter().cloned())
                .chain([(
                    *target,
                    posted(Sender::Agent { from: *actor }, text.clone()),
                )])
                .collect(),
            Self::Pay {
                agent,
                status,
                report,
            } => iter::once((
                *agent,
                Control::Status {
                    status: status.clone(),
                }
                .into(),
            ))
            .chain(report.as_ref().map(|report| report_row(*agent, report)))
            .collect(),
            Self::Close {
                target,
                closed,
                taken: command,
                withdrawn,
                failed,
                report,
            } => closed_rows(closed)
                .chain(command.map(|command| (*target, taken(command))))
                .chain(
                    failed
                        .as_ref()
                        .map(|why| (*target, failed_row(why.clone()))),
                )
                .chain(withdrawn_row(*target, withdrawn))
                .chain([(*target, Control::SessionClosed.into())])
                .chain(report.as_ref().map(|report| report_row(*target, report)))
                .collect(),
            Self::Dismiss {
                actor,
                helper,
                closed,
                rows,
            } => closed_rows(closed)
                .chain([(*helper, Control::SessionClosed.into())])
                .chain(part(*actor, rows.iter().cloned()))
                .collect(),
            Self::Clear {
                owner,
                command,
                closed,
                withdrawn,
            } => closed_rows(closed)
                .chain([(*owner, taken(*command)), (*owner, Control::Cleared.into())])
                .chain(withdrawn_row(*owner, withdrawn))
                .chain([(*owner, Transcript::Cleared.into())])
                .collect(),
            Self::Rebind {
                owner,
                system,
                closed,
                withdrawn,
            } => closed_rows(closed)
                .chain([(*owner, Control::Rebound.into())])
                .chain(withdrawn_row(*owner, withdrawn))
                .chain([(*owner, system_row(system))])
                .collect(),
            Self::Fire {
                agent,
                booking,
                wakeup,
                ..
            } => wakeup
                .iter()
                .map(|(origin, text)| {
                    let sender = Sender::Wakeup {
                        booking: *booking,
                        origin: *origin,
                    };
                    (*agent, posted(sender, text.clone()))
                })
                .collect(),
            Self::Stage(seeds) => seeds
                .iter()
                .map(|(agent, kind, text)| (*agent, posted(Sender::Seed(*kind), text.clone())))
                .collect(),
            Self::Open {
                agent,
                turn,
                interrupted,
                imported,
                discarded,
                reserved: _,
                note,
                rows,
                report,
            } => report
                .iter()
                .map(|_| (*agent, failed_row(Cause::Restarted)))
                .chain([(
                    *agent,
                    Control::SessionResumed {
                        interrupted: *interrupted,
                        imported: imported.clone(),
                    }
                    .into(),
                )])
                .chain(withdrawn_row(*agent, discarded))
                .chain([(
                    *agent,
                    Transcript::Import {
                        turn: *turn,
                        message: note.clone(),
                    }
                    .into(),
                )])
                .chain(part(*agent, rows.iter().cloned()))
                .chain(report.as_ref().map(|report| report_row(*agent, report)))
                .collect(),
        }
    }
}

fn part(
    agent: AgentId,
    rows: impl IntoIterator<Item = Presentation>,
) -> impl Iterator<Item = (AgentId, Record)> {
    rows.into_iter().map(move |row| (agent, row.into()))
}

fn system_row(text: &str) -> Record {
    Transcript::System {
        text: text.to_owned(),
    }
    .into()
}

fn posted(sender: Sender, text: String) -> Record {
    Control::Posted(Post { sender, text }).into()
}

fn taken(id: PostId) -> Record {
    Control::Taken {
        posts: NonEmpty::one(id),
    }
    .into()
}

fn failed_row(why: Cause) -> Record {
    Control::Status {
        status: Status::Failed(why),
    }
    .into()
}

fn born_rows(
    child: AgentId,
    inherited: Option<&Inherited>,
    system: &str,
) -> impl Iterator<Item = (AgentId, Record)> {
    inherited
        .map(|inherited| {
            Transcript::Inherited {
                turns: inherited.turns.clone(),
                evictions: inherited.evictions.clone(),
            }
            .into()
        })
        .into_iter()
        .chain([system_row(system)])
        .map(move |row| (child, row))
}

fn closed_rows(closed: &[AgentId]) -> impl Iterator<Item = (AgentId, Record)> {
    closed
        .iter()
        .map(|&agent| (agent, Control::SessionClosed.into()))
}

fn withdrawn_row(agent: AgentId, posts: &[PostId]) -> Option<(AgentId, Record)> {
    NonEmpty::collect(posts.iter().copied())
        .map(|posts| (agent, Control::Withdrawn { posts }.into()))
}

/// `child`'s report, as its parent reads it.
fn report_row(child: AgentId, (parent, text): &(AgentId, String)) -> (AgentId, Record) {
    (*parent, posted(Sender::Report { child }, text.clone()))
}

/// The state a line is applied to.
pub(crate) struct Pre<'a> {
    pub(crate) number: u64,
    pub(crate) stamp: u64,
    pub(crate) forest: &'a Forest,
    pub(crate) states: BTreeMap<AgentId, &'a ControlState>,
    /// The transcript of [`Line::context_agent`], when the line has one.
    pub(crate) context: Option<&'a Context>,
}

/// The builders fill in every field a decision takes from the pre-state, so
/// that [`Line::apply`] accepts it.
impl Pre<'_> {
    /// A payment by `agent`; `report` is what a parent owed a reply is told.
    ///
    /// # Errors
    /// The agent is closed, or a report is given and it has no parent.
    pub(crate) fn pay(
        &self,
        agent: AgentId,
        status: Status<FOValue>,
        report: Option<String>,
    ) -> Result<Decision, Refusal> {
        let report = self.addressed(agent, report)?;
        Ok(Decision::Pay {
            agent,
            status,
            report,
        })
    }

    /// The close of `target` and all below it, failing it with `cause` if it owes a reply.
    ///
    /// # Errors
    /// The agent is closed, or a report is given and it has no parent.
    pub(crate) fn close(
        &self,
        target: AgentId,
        taken: Option<PostId>,
        cause: Cause,
        report: Option<String>,
    ) -> Result<Decision, Refusal> {
        let parent = self.node(target)?.lineage.parent();
        let mail = self.state(target)?.mail();
        Ok(Decision::Close {
            target,
            closed: self.below(target),
            taken,
            withdrawn: withdrawn_at_close(mail, taken),
            failed: mail.owes(parent).then_some(cause),
            report: self.addressed(target, report)?,
        })
    }

    /// # Errors
    /// The actor or helper is closed.
    pub(crate) fn dismiss(
        &self,
        actor: AgentId,
        helper: AgentId,
        rows: Vec<Presentation>,
    ) -> Result<Decision, Refusal> {
        let _ = self.node(actor)?;
        let _ = self.node(helper)?;
        Ok(Decision::Dismiss {
            actor,
            helper,
            closed: self.below(helper),
            rows,
        })
    }

    /// # Errors
    /// The owner is closed.
    pub(crate) fn clear(&self, owner: AgentId, command: PostId) -> Result<Decision, Refusal> {
        Ok(Decision::Clear {
            owner,
            command,
            closed: self.below(owner),
            withdrawn: self.superseded(owner, true)?,
        })
    }

    /// # Errors
    /// The owner is closed.
    pub(crate) fn rebind(&self, owner: AgentId, system: String) -> Result<Decision, Refusal> {
        Ok(Decision::Rebind {
            owner,
            system,
            closed: self.below(owner),
            withdrawn: self.superseded(owner, false)?,
        })
    }

    /// A fire of `label`'s current booking, posting `text` unless a wakeup is pending.
    ///
    /// # Errors
    /// The agent holds no booking under `label`.
    pub(crate) fn fire(
        &self,
        agent: AgentId,
        label: &str,
        next_unix_ms: Option<u64>,
        text: String,
    ) -> Result<Decision, Refusal> {
        let (state, booking, schedule) = self.booking(agent, label)?;
        Ok(Decision::Fire {
            agent,
            label: label.into(),
            booking,
            next_unix_ms,
            wakeup: (!wakeup_pending(state, booking)).then_some((schedule.origin, text)),
        })
    }

    /// The opening of a reopened `agent`, leaving `reserved` pending.
    ///
    /// # Errors
    /// The agent is closed, its context is not given, or a report is given and
    /// it has no parent.
    pub(crate) fn open(
        &self,
        agent: AgentId,
        reserved: Option<PostId>,
        note: ChatMessage,
        rows: Vec<Presentation>,
        report: Option<String>,
    ) -> Result<Decision, Refusal> {
        let (interrupted, imported, discarded) = opening_mail(self.state(agent)?, reserved);
        Ok(Decision::Open {
            agent,
            turn: self.context_of(agent)?.next_id(),
            interrupted,
            imported,
            discarded,
            reserved,
            note,
            rows,
            report: self.addressed(agent, report)?,
        })
    }

    fn refuse(&self, why: impl Into<String>) -> Refusal {
        Refusal::at(Seq::new(self.number, 0), why)
    }

    /// A field of `act` must hold what the pre-state makes it.
    fn expect<T: PartialEq + fmt::Debug + ?Sized>(
        &self,
        act: &str,
        field: &str,
        found: &T,
        expected: &T,
    ) -> Result<(), Refusal> {
        if found == expected {
            return Ok(());
        }
        Err(self.refuse(format!(
            "{act}: field `{field}` is {found:?}, but the state before the line requires {expected:?}"
        )))
    }

    fn node(&self, id: AgentId) -> Result<&Node, Refusal> {
        self.forest
            .get(id)
            .filter(|node| node.is_open())
            .ok_or_else(|| self.refuse(format!("agent {id} is unknown or closed")))
    }

    fn state(&self, id: AgentId) -> Result<&ControlState, Refusal> {
        self.states.get(&id).copied().ok_or_else(|| {
            self.refuse(format!(
                "agent {id} has no control pre-state here: the line must carry every agent its decision touches, and a live writer must hold their cells"
            ))
        })
    }

    /// `agent`'s state, and its booking of `label`: the number and the schedule.
    fn booking(
        &self,
        agent: AgentId,
        label: &str,
    ) -> Result<(&ControlState, u64, &Schedule), Refusal> {
        let state = self.state(agent)?;
        let (booking, schedule) = state
            .schedules()
            .bookings()
            .find_map(|(name, booking, schedule)| (name == label).then_some((booking, schedule)))
            .ok_or_else(|| self.refuse(format!("agent {agent} has no booking {label:?}")))?;
        Ok((state, booking, schedule))
    }

    fn context_of(&self, id: AgentId) -> Result<&Context, Refusal> {
        match self.context {
            Some(context) if context.agent() == id => Ok(context),
            Some(context) => Err(self.refuse(format!(
                "this line needs agent {id}'s transcript pre-state, not agent {}'s",
                context.agent()
            ))),
            None => Err(self.refuse(format!(
                "this line needs agent {id}'s transcript pre-state, and none is given"
            ))),
        }
    }

    /// Every open agent below `root`, deepest first.
    fn below(&self, root: AgentId) -> Vec<AgentId> {
        self.forest
            .subtree(root)
            .into_iter()
            .rev()
            .filter(|id| *id != root)
            .collect()
    }

    /// `text` addressed to `agent`'s parent.
    fn addressed(
        &self,
        agent: AgentId,
        text: Option<String>,
    ) -> Result<Option<(AgentId, String)>, Refusal> {
        let parent = self.node(agent)?.lineage.parent();
        text.map(|text| {
            parent
                .map(|parent| (parent, text))
                .ok_or_else(|| self.refuse(format!("agent {agent} has no parent to report to")))
        })
        .transpose()
    }

    /// The pending posts a clear, or else a rebind, of `owner` withdraws: what
    /// the epoch it ends can no longer answer.
    fn superseded(&self, owner: AgentId, clearing: bool) -> Result<Vec<PostId>, Refusal> {
        let epoch = self.node(owner)?.epoch;
        let ended = |mut from| {
            while let Some(node) = self.forest.get(from) {
                let Lineage::Helper { parent } = node.lineage else {
                    return false;
                };
                if parent == owner {
                    return node.birth > epoch;
                }
                from = parent;
            }
            false
        };
        Ok(self
            .state(owner)?
            .mail()
            .pending()
            .filter(|(_, post)| match post.sender {
                Sender::Report { .. } | Sender::Surface => true,
                Sender::Wakeup { .. } => clearing,
                Sender::Agent { from } => ended(from),
                Sender::Human { .. } | Sender::Command(_) | Sender::Seed(_) => false,
            })
            .map(|(id, _)| id)
            .collect())
    }
}

fn withdrawn_at_close(mail: &Mail, taken: Option<PostId>) -> Vec<PostId> {
    mail.pending()
        .map(|(id, _)| id)
        .filter(|id| Some(*id) != taken)
        .collect()
}

fn wakeup_pending(state: &ControlState, booking: u64) -> bool {
    state.mail().pending().any(|(_, post)| {
        matches!(post.sender, Sender::Wakeup { booking: pending, .. } if pending == booking)
    })
}

/// What a pending post becomes when its agent reopens: interrupted, imported, discarded.
pub(super) fn opening_mail(
    state: &ControlState,
    reserved: Option<PostId>,
) -> (bool, Vec<PostId>, Vec<PostId>) {
    let mail = state.mail();
    let mut interrupted = matches!(mail.life(), Life::Working(_) | Life::Interrupted);
    let mut imported = Vec::new();
    let mut discarded = Vec::new();
    for (id, post) in mail.pending().filter(|(id, _)| Some(*id) != reserved) {
        match &post.sender {
            Sender::Human { .. }
            | Sender::Agent { .. }
            | Sender::Report { .. }
            | Sender::Seed(SeedKind::Prompt) => {
                interrupted = true;
                imported.push(id);
            }
            Sender::Wakeup { .. } => imported.push(id),
            Sender::Command(_) | Sender::Surface | Sender::Seed(SeedKind::Continue) => {
                discarded.push(id);
            }
        }
    }
    (interrupted, imported, discarded)
}

/// Whether an opening has anything to settle, resolve or announce.
pub(super) fn opens(
    state: &ControlState,
    parent: Option<AgentId>,
    imported: &[PostId],
    discarded: &[PostId],
) -> bool {
    let mail = state.mail();
    mail.opening_due()
        || !imported.is_empty()
        || !discarded.is_empty()
        || mail.job().is_some()
        || mail.owes(parent)
}

fn stepped_node<'a>(
    delta: &'a mut ForestDelta,
    pre: &Pre<'_>,
    agent: AgentId,
) -> Result<&'a mut Node, Refusal> {
    Ok(match delta.entry(agent) {
        Entry::Occupied(node) => node.into_mut(),
        Entry::Vacant(vacant) => vacant.insert(Node {
            last: pre.number,
            ..*pre.node(agent)?
        }),
    })
}

fn stepped_state<'a>(
    touched: &'a mut BTreeMap<AgentId, ControlState>,
    pre: &Pre<'_>,
    agent: AgentId,
) -> Result<&'a mut ControlState, Refusal> {
    Ok(match touched.entry(agent) {
        Entry::Occupied(state) => state.into_mut(),
        Entry::Vacant(vacant) => vacant.insert(pre.state(agent)?.clone()),
    })
}

/// What accepting a line does to the folds: the agents it touches, and no others.
#[derive(Default)]
pub(crate) struct Stepped {
    pub(super) delta: ForestDelta,
    pub(crate) touched: BTreeMap<AgentId, ControlState>,
}

impl Stepped {
    /// `agent`'s node and state, copied from `pre` when first touched.
    fn touch(
        &mut self,
        pre: &Pre<'_>,
        agent: AgentId,
    ) -> Result<(&mut Node, &mut ControlState), Refusal> {
        Ok((
            stepped_node(&mut self.delta, pre, agent)?,
            stepped_state(&mut self.touched, pre, agent)?,
        ))
    }

    /// [`Self::touch`], for an agent the line projects a row to.
    fn slice(
        &mut self,
        pre: &Pre<'_>,
        agent: AgentId,
    ) -> Result<(&mut Node, &mut ControlState), Refusal> {
        let (node, state) = self.touch(pre, agent)?;
        node.last_slice = pre.number;
        Ok((node, state))
    }

    fn post(
        &mut self,
        pre: &Pre<'_>,
        agent: AgentId,
        sender: Sender,
        text: String,
    ) -> Result<(), Refusal> {
        let (_, state) = self.slice(pre, agent)?;
        state
            .mail
            .enqueue(pre.number, Post { sender, text })
            .map_err(|why| pre.refuse(format!("agent {agent}: {why}")))
    }

    fn report(
        &mut self,
        pre: &Pre<'_>,
        child: AgentId,
        report: Option<&(AgentId, String)>,
    ) -> Result<(), Refusal> {
        report.map_or(Ok(()), |(parent, text)| {
            self.post(pre, *parent, Sender::Report { child }, text.clone())
        })
    }

    /// Close `agent`, which fails with `why` when it owed a reply.
    fn seal(&mut self, pre: &Pre<'_>, agent: AgentId, why: Option<Cause>) -> Result<(), Refusal> {
        let (node, state) = self.slice(pre, agent)?;
        state.mail.close(pre.number, why);
        state.schedules.clear();
        node.end = End::Closed(pre.number);
        node.epoch = pre.number;
        Ok(())
    }

    /// Close `agents` as ended.
    fn seal_ended(&mut self, pre: &Pre<'_>, agents: &[AgentId]) -> Result<(), Refusal> {
        agents.iter().try_for_each(|&agent| {
            let parent = pre.node(agent)?.lineage.parent();
            let owes = pre.state(agent)?.mail().owes(parent);
            self.seal(pre, agent, owes.then_some(Cause::Ended))
        })
    }

    /// Add `child` to the forest, under `root`.
    fn newborn(
        &mut self,
        pre: &Pre<'_>,
        child: AgentId,
        started: &Started,
        root: AgentId,
    ) -> Result<(), Refusal> {
        if pre.forest.get(child).is_some() || child.get().checked_add(1).is_none() {
            return Err(pre.refuse(format!(
                "the birth ID {child} is already used or exhausts the agent ID space"
            )));
        }
        let _ = self.delta.insert(
            child,
            Node {
                lineage: started.lineage,
                root,
                birth: pre.number,
                last: pre.number,
                last_slice: pre.number,
                epoch: pre.number,
                end: End::Open,
            },
        );
        let _ = self
            .touched
            .insert(child, ControlState::open(started.selected.clone()));
        Ok(())
    }

    /// A birth: a fresh child of an older, open actor, whose inheritance it witnesses.
    fn birth(
        &mut self,
        pre: &Pre<'_>,
        child: AgentId,
        actor: AgentId,
        started: &Started,
        inherited: Option<&Inherited>,
    ) -> Result<(), Refusal> {
        let root = pre.node(actor)?.root;
        if actor >= child {
            return Err(pre.refuse(format!(
                "a birth needs an actor older than its child, not agent {actor} for agent {child}"
            )));
        }
        if let Some(inherited) = inherited {
            let context = pre.context_of(actor)?;
            if context.linked() != inherited.turns || context.evictions() != inherited.evictions {
                return Err(pre.refuse(format!(
                    "birth: field `inherited` is not the exact snapshot of agent {actor}'s linked rows and evictions"
                )));
            }
        }
        let root = started.lineage.parent().map_or(child, |_| root);
        self.newborn(pre, child, started, root)
    }

    /// Rows with no control among them leave the agent's state untouched, so
    /// they need none.
    fn local(
        &mut self,
        pre: &Pre<'_>,
        agent: AgentId,
        rows: &NonEmpty<LocalRow>,
    ) -> Result<(), Refusal> {
        let node = stepped_node(&mut self.delta, pre, agent)?;
        node.last_slice = pre.number;
        let parent = node.lineage.parent();
        let mut controls = rows
            .iter()
            .enumerate()
            .filter_map(|(slot, row)| match row {
                LocalRow::Control(control) => Some((slot, control)),
                LocalRow::Authored(_) => None,
            })
            .peekable();
        if controls.peek().is_none() {
            return Ok(());
        }
        let state = stepped_state(&mut self.touched, pre, agent)?;
        controls.try_for_each(|(slot, control)| {
            state
                .step_local(pre.number, parent, control)
                .map_err(|why| {
                    Refusal::at(Seq::new(pre.number, slot), format!("agent {agent}: {why}"))
                })
        })
    }

    fn decide(&mut self, pre: &Pre<'_>, decision: &Decision) -> Result<(), Refusal> {
        match decision {
            Decision::Found { started, .. } => {
                if !matches!(started.lineage, Lineage::Found { .. }) {
                    return Err(pre.refuse("the founding agent has Found lineage"));
                }
                self.newborn(pre, AgentId::new(0), started, AgentId::new(0))
            }
            Decision::Spawn {
                child,
                started,
                task,
                inherited,
                system: _,
                rows,
            } => {
                let Lineage::Helper { parent } = started.lineage else {
                    return Err(pre.refuse("a spawn births a helper: its lineage names the parent"));
                };
                self.birth(pre, *child, parent, started, inherited.as_ref())?;
                if !rows.is_empty() {
                    let _ = self.slice(pre, parent)?;
                }
                self.post(pre, *child, Sender::Agent { from: parent }, task.clone())
            }
            Decision::Hatch {
                child,
                started,
                command,
                inherited,
                system: _,
                rows: _,
            } => {
                let (actor, branch) = match started.lineage {
                    Lineage::New { actor } => (actor, false),
                    Lineage::Branch { actor } => (actor, true),
                    Lineage::Found { .. } | Lineage::Helper { .. } => {
                        return Err(pre.refuse("a hatch is a /new or a /branch of its actor"));
                    }
                };
                if branch != inherited.is_some() {
                    return Err(pre.refuse(
                        "a branch must inherit from its older actor, and /new must not inherit",
                    ));
                }
                self.birth(pre, *child, actor, started, inherited.as_ref())?;
                let pending = pre
                    .state(actor)?
                    .mail()
                    .post(*command)
                    .map(|post| &post.sender);
                let ((true, Some(Sender::Command(Verb::Branch { name })))
                | (false, Some(Sender::Command(Verb::New { name })))) = (branch, pending)
                else {
                    return Err(pre.refuse(format!(
                        "hatch: field `command` is {}, which is not the pending command that hatches this agent",
                        command.get()
                    )));
                };
                if name.as_ref().is_some_and(|name| *name != started.name) {
                    return Err(pre.refuse("the hatch name differs from the requested name"));
                }
                let parent = pre.node(actor)?.lineage.parent();
                let (_, state) = self.slice(pre, actor)?;
                state
                    .mail
                    .take_one(*command, parent)
                    .map_err(|why| pre.refuse(format!("agent {actor}: {why}")))
            }
            Decision::Message {
                actor,
                target,
                text,
                rows,
            } => {
                let _ = pre.node(*actor)?;
                let _ = pre.node(*target)?;
                if actor == target {
                    return Err(pre.refuse("a message needs two distinct endpoints"));
                }
                if !rows.is_empty() {
                    let _ = self.slice(pre, *actor)?;
                }
                self.post(pre, *target, Sender::Agent { from: *actor }, text.clone())
            }
            Decision::Pay {
                agent,
                status,
                report,
            } => {
                let parent = pre.node(*agent)?.lineage.parent();
                let mail = pre.state(*agent)?.mail();
                if parent.is_none() && !mail.answering() {
                    return Err(pre.refuse("a root may reply only to a taken, unanswered seed"));
                }
                pre.expect(
                    "payment",
                    "report",
                    &report.as_ref().map(|(to, _)| *to),
                    &parent.filter(|_| mail.owes(parent)),
                )?;
                let (_, state) = self.slice(pre, *agent)?;
                state.mail.pay(pre.number, parent, status.clone());
                if parent.is_some() {
                    state.schedules.clear();
                }
                self.report(pre, *agent, report.as_ref())
            }
            Decision::Close {
                target,
                closed,
                taken,
                withdrawn,
                failed,
                report,
            } => {
                let parent = pre.node(*target)?.lineage.parent();
                let mail = pre.state(*target)?.mail();
                pre.expect("close", "closed", closed, &pre.below(*target))?;
                if taken.is_some_and(|id| {
                    !matches!(
                        mail.post(id),
                        Some(Post {
                            sender: Sender::Command(Verb::Close),
                            ..
                        })
                    )
                }) {
                    return Err(pre.refuse(
                        "close: field `taken` names no pending /close; only a self-close takes one",
                    ));
                }
                pre.expect(
                    "close",
                    "withdrawn",
                    withdrawn,
                    &withdrawn_at_close(mail, *taken),
                )?;
                pre.expect("close", "failed", &failed.is_some(), &mail.owes(parent))?;
                pre.expect(
                    "close",
                    "report",
                    &report.as_ref().map(|(to, _)| *to),
                    &parent.filter(|_| mail.owes(parent)),
                )?;
                self.seal_ended(pre, closed)?;
                self.seal(pre, *target, failed.clone())?;
                self.report(pre, *target, report.as_ref())
            }
            Decision::Dismiss {
                actor,
                helper,
                closed,
                rows,
            } => {
                let epoch = pre.node(*actor)?.epoch;
                let child = pre.node(*helper)?;
                if child.lineage.parent() != Some(*actor) || child.birth <= epoch {
                    return Err(pre.refuse(
                        "dismissal needs an open direct helper born in the actor's current epoch",
                    ));
                }
                pre.expect("dismissal", "closed", closed, &pre.below(*helper))?;
                self.seal_ended(pre, closed)?;
                self.seal_ended(pre, &[*helper])?;
                if !rows.is_empty() {
                    let _ = self.slice(pre, *actor)?;
                }
                Ok(())
            }
            Decision::Clear {
                owner,
                command,
                closed,
                withdrawn,
            } => {
                let parent = pre.node(*owner)?.lineage.parent();
                let mail = pre.state(*owner)?.mail();
                if !matches!(
                    mail.post(*command),
                    Some(Post {
                        sender: Sender::Command(Verb::Clear),
                        ..
                    })
                ) {
                    return Err(pre.refuse("clear: field `command` names no pending /clear"));
                }
                if parent.is_some() && mail.answering() {
                    return Err(pre.refuse("a clear requires no taken parent request"));
                }
                pre.expect("clear", "closed", closed, &pre.below(*owner))?;
                pre.expect(
                    "clear",
                    "withdrawn",
                    withdrawn,
                    &pre.superseded(*owner, true)?,
                )?;
                self.seal_ended(pre, closed)?;
                let (node, state) = self.slice(pre, *owner)?;
                node.epoch = pre.number;
                state.schedules.clear();
                state
                    .mail
                    .clear_epoch(*command, withdrawn)
                    .map_err(|why| pre.refuse(format!("agent {owner}: {why}")))
            }
            Decision::Rebind {
                owner,
                system: _,
                closed,
                withdrawn,
            } => {
                if pre.node(*owner)?.lineage.parent().is_some() {
                    return Err(pre.refuse("only a human root can rebind"));
                }
                pre.expect("rebind", "closed", closed, &pre.below(*owner))?;
                pre.expect(
                    "rebind",
                    "withdrawn",
                    withdrawn,
                    &pre.superseded(*owner, false)?,
                )?;
                self.seal_ended(pre, closed)?;
                let (node, state) = self.slice(pre, *owner)?;
                node.epoch = pre.number;
                state
                    .mail
                    .rebind_epoch(withdrawn)
                    .map_err(|why| pre.refuse(format!("agent {owner}: {why}")))
            }
            Decision::Fire {
                agent,
                label,
                booking,
                next_unix_ms,
                wakeup,
            } => {
                let _ = pre.node(*agent)?;
                let (state, current, schedule) = pre.booking(*agent, label)?;
                pre.expect("fire", "booking", booking, &current)?;
                if next_unix_ms.is_some() && schedule.cron.is_none() {
                    return Err(pre.refuse(
                        "fire: field `next_unix_ms` is set, but only a recurring booking has a successor; a one-shot booking, or a cron with no later time, is consumed",
                    ));
                }
                if next_unix_ms.is_some_and(|time| time <= pre.stamp) {
                    return Err(pre.refuse(format!(
                        "fire: field `next_unix_ms` must be after the line's time, {}",
                        pre.stamp
                    )));
                }
                if wakeup.is_some() == wakeup_pending(state, current) {
                    return Err(pre.refuse(
                        "fire: field `wakeup` is set exactly when that booking has no wakeup pending",
                    ));
                }
                if let Some((origin, _)) = wakeup {
                    pre.expect("fire", "wakeup.origin", origin, &schedule.origin)?;
                }
                let refuse = |why: String| pre.refuse(format!("agent {agent}: {why}"));
                let (_, state) = self.touch(pre, *agent)?;
                state.schedules.fire(label, *next_unix_ms).map_err(refuse)?;
                wakeup.as_ref().map_or(Ok(()), |(origin, text)| {
                    let sender = Sender::Wakeup {
                        booking: *booking,
                        origin: *origin,
                    };
                    self.post(pre, *agent, sender, text.clone())
                })
            }
            Decision::Stage(seeds) => {
                let mut seen = BTreeSet::new();
                seeds.iter().try_for_each(|(agent, kind, text)| {
                    if pre.node(*agent)?.lineage.parent().is_some() || !seen.insert(*agent) {
                        return Err(pre.refuse(
                            "a stage posts one seed to each distinct, open human root and nothing else",
                        ));
                    }
                    self.post(pre, *agent, Sender::Seed(*kind), text.clone())
                })
            }
            Decision::Open {
                agent,
                turn,
                interrupted,
                imported,
                discarded,
                reserved,
                note,
                rows: _,
                report,
            } => {
                let parent = pre.node(*agent)?.lineage.parent();
                let state = pre.state(*agent)?;
                let mail = state.mail();
                if reserved.is_some_and(|id| {
                    !matches!(
                        mail.post(id),
                        Some(Post {
                            sender: Sender::Seed(_),
                            ..
                        })
                    )
                }) {
                    return Err(pre.refuse("opening: field `reserved` names no pending seed"));
                }
                if note.role != ChatRole::User {
                    return Err(pre.refuse("opening: field `note` must be a user message"));
                }
                let (stopped, arrived, dropped) = opening_mail(state, *reserved);
                if !opens(state, parent, &arrived, &dropped) {
                    return Err(pre.refuse("an opening must settle or import something"));
                }
                pre.expect("opening", "turn", turn, &pre.context_of(*agent)?.next_id())?;
                pre.expect("opening", "interrupted", interrupted, &stopped)?;
                pre.expect("opening", "imported", imported, &arrived)?;
                pre.expect("opening", "discarded", discarded, &dropped)?;
                pre.expect(
                    "opening",
                    "report",
                    &report.as_ref().map(|(to, _)| *to),
                    &parent.filter(|_| mail.owes(parent)),
                )?;
                let (_, state) = self.slice(pre, *agent)?;
                state
                    .mail
                    .reopen(pre.number, parent, *interrupted, imported, discarded)
                    .map_err(|why| pre.refuse(format!("agent {agent}: {why}")))?;
                self.report(pre, *agent, report.as_ref())
            }
        }
    }
}
