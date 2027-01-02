//! The lines of a log: a [`Decision`], which may cross agents, and one
//! agent's own rows. [`Line::apply`] checks a line against the state before it
//! for what the folds and readers rely on, and steps the folds; [`Line::project`]
//! is what a reader sees. What a decision chooses is its builder's, in
//! [`build`]. No I/O, and no mutation of the pre-state.

pub(super) mod build;

use super::forest::{End, ForestDelta, Node};
use super::{
    AgentCommand, AgentId, Audience, Cause, Control, ControlState, EnquiryAction, Forensic, Forest,
    JobId, Life, Lineage, Listening, LocalControl, LocalRow, Mail, Memory, NonEmpty, Picture, Post,
    PostId, PostingId, Record, Schedule, ScheduleOrigin, SeedKind, Sender, Seq, SideRow, Started,
    Status, Token, Transcript,
};
use ral_core::data::FOValue;
use ral_core::syntax::quoted_any;
use serde::{Deserialize, Serialize};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("refused line {line}, slot {slot}: {reason}")]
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

/// One physical line: an act of the exarchate, or rows one agent writes alone.
/// The log's enums are tagged externally: an internally tagged one is read
/// through serde's buffer, which recurses on the native stack.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Line {
    Decision(Decision),
    Local {
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
    },
}

/// A child of `actor`; `rows` are the actor's record of the birth.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Birth {
    pub(crate) child: AgentId,
    pub(crate) actor: AgentId,
    pub(crate) started: Started,
    pub(crate) kind: BirthKind,
    pub(crate) system: String,
    pub(crate) rows: Vec<SideRow>,
}

/// A helper is owed its task; a `/new` or `/branch` takes its command.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum BirthKind {
    Helper { task: String, memory: Memory },
    Listener(Box<Listening>),
    New { command: PostId },
    Branch { command: PostId },
}

impl BirthKind {
    pub(crate) fn act(&self) -> EnquiryAction {
        match self {
            Self::Helper { .. } | Self::Listener(_) => EnquiryAction::Spawn,
            Self::New { .. } => EnquiryAction::New,
            Self::Branch { .. } => EnquiryAction::Branch,
        }
    }

    /// Whether the child opens with its actor's context.
    pub(crate) fn memory(&self) -> Memory {
        match self {
            Self::Helper { memory, .. } => *memory,
            Self::Branch { .. } => Memory::Mnemon,
            Self::Listener(_) | Self::New { .. } => Memory::Amnemon,
        }
    }
}

impl Birth {
    pub(crate) fn lineage(&self) -> Lineage {
        let actor = self.actor;
        match self.kind {
            BirthKind::Helper { .. } => Lineage::Helper { parent: actor },
            BirthKind::Listener(_) => Lineage::Listener { parent: actor },
            BirthKind::New { .. } => Lineage::New { actor },
            BirthKind::Branch { .. } => Lineage::Branch { actor },
        }
    }

    /// The first line of a listener's tab, which its model does not read.
    fn heard(&self) -> Option<Record> {
        let BirthKind::Listener(on) = &self.kind else {
            return None;
        };
        let text = on.source();
        Some(SideRow::from(Forensic::SystemNote { text }).into())
    }

    /// What the child is born to do, and who asks.
    fn task(&self) -> Option<(Sender, &str)> {
        match &self.kind {
            BirthKind::Helper { task, .. } => {
                let (from, audience) = (self.actor, Audience::Private);
                Some((Sender::Agent { from, audience }, task))
            }
            BirthKind::Listener(_) | BirthKind::New { .. } | BirthKind::Branch { .. } => None,
        }
    }

    pub(crate) fn command(&self) -> Option<PostId> {
        match self.kind {
            BirthKind::New { command } | BirthKind::Branch { command } => Some(command),
            BirthKind::Helper { .. } | BirthKind::Listener(_) => None,
        }
    }

    /// The agent whose context the child opens with.
    pub(crate) fn inherits_from(&self) -> Option<AgentId> {
        (self.kind.memory() == Memory::Mnemon).then_some(self.actor)
    }
}

/// Where the agents of an exarchate work. A launch with the same [`flag`](Self::flag) resumes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShellLocation {
    Here,
    At(String),
    /// In a virtual machine, which ends with the exarchate.
    Machine,
    /// Nowhere, since they have no tools.
    Chat,
}

impl ShellLocation {
    /// The location that a start line or a command line names.
    pub(crate) fn of(place: Option<&String>, machine: bool, tools: bool) -> Self {
        match place {
            Some(place) => Self::At(place.clone()),
            None if machine => Self::Machine,
            None if tools => Self::Here,
            None => Self::Chat,
        }
    }

    pub(crate) fn flag(&self) -> String {
        match self {
            Self::Here => String::new(),
            Self::At(place) => format!(" --at {}", quoted_any(place)),
            Self::Machine => " --vm".into(),
            Self::Chat => " --chat".into(),
        }
    }
}

/// Who dismisses, and what the line then bears of it: the number of a window's action, or the
/// agent's rows.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Dismisser {
    Person { window: Token, action: u64 },
    Agent { agent: AgentId, rows: Vec<SideRow> },
}

impl Dismisser {
    pub(crate) fn is_person(&self) -> bool {
        matches!(self, Self::Person { .. })
    }
}

/// One act of the exarchate. `closed`, or `below`, holds the proper open descendants of the
/// agent that it is done to, children before their parents.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Decision {
    // An older log is refused at its first line, since the log bears no other number.
    #[serde(rename = "start_35")]
    Start {
        started: Started,
        /// Whether its agents have tools; a chat's have none.
        tools: bool,
        /// The place where the exarchate's shells are, if not here.
        #[serde(skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        /// A headless run: one that returns a reply.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        returns: bool,
        /// The exarchate's shells were in a virtual machine.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        machine: bool,
        system: String,
    },
    Birth(Birth),
    /// `text` for each of `to`; `rows` are the author's, and none once it has ended.
    Post {
        posting: PostingId,
        from: AgentId,
        audience: Audience,
        to: Vec<AgentId>,
        text: String,
        rows: Vec<SideRow>,
    },
    /// A payment, or a root's reply. `report` is the parent owed and what it is told.
    Pay {
        agent: AgentId,
        /// The job that this ends, and whether it was stopped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settles: Option<(JobId, bool)>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rows: Vec<SideRow>,
        status: Status<FOValue>,
        report: Option<(AgentId, String)>,
        /// The reply's post, if it is on the board.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        posting: Option<PostingId>,
    },
    Close {
        target: AgentId,
        closed: Vec<AgentId>,
        /// The failure of an owed reply, and what tells the parent.
        report: Option<(Cause, (AgentId, String))>,
    },
    /// `report` is a parent owed an answer, which hears of the person's dismissals alone, and what
    /// it is told.
    Dismiss {
        by: Dismisser,
        target: AgentId,
        below: Vec<AgentId>,
        report: Option<(AgentId, String)>,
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
        note: String,
        received: String,
        /// Those of the imported posts, in their order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pictures: Vec<Picture>,
        rows: Vec<SideRow>,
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

    /// The agent born on this line, whose transcript rows open its context, its
    /// start, and whose context it opens with.
    pub(crate) fn newborn(&self) -> Option<(AgentId, &Started, Option<AgentId>)> {
        let Self::Decision(decision) = self else {
            return None;
        };
        match decision {
            Decision::Start { started, .. } => Some((AgentId::new(0), started, None)),
            Decision::Birth(birth) => Some((birth.child, &birth.started, birth.inherits_from())),
            Decision::Post { .. }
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

    /// Project records in physical order: the `k`-th row takes slot `k`.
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
    pub(crate) fn apply(&self, pre: &PreState<'_>) -> Result<LineEffect, Refusal> {
        if matches!(self, Self::Decision(Decision::Start { .. })) != (pre.number == 1) {
            return Err(pre.refuse("line 1, and only line 1, founds the exarchate"));
        }
        let mut stepped = LineEffect::default();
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
            Self::Start { .. } => vec![AgentId::new(0)],
            Self::Birth(birth) => vec![birth.child, birth.actor],
            Self::Post { from, to, rows, .. } => {
                let author = (!rows.is_empty()).then_some(from);
                author.into_iter().chain(to).copied().collect()
            }
            Self::Pay { agent, .. } | Self::Fire { agent, .. } | Self::Open { agent, .. } => {
                vec![*agent]
            }
            Self::Close { target, .. } => vec![*target],
            Self::Dismiss { by, target, .. } => match by {
                Dismisser::Person { .. } => vec![*target],
                Dismisser::Agent { agent, .. } => vec![*agent, *target],
            },
            Self::Clear { owner, .. } | Self::Rebind { owner, .. } => vec![*owner],
            Self::Stage(seeds) => seeds.iter().map(|(agent, _, _)| *agent).collect(),
        }
    }

    fn project(&self) -> Vec<(AgentId, Record)> {
        match self {
            Self::Start {
                started,
                tools: _,
                place: _,
                returns: _,
                machine: _,
                system,
            } => {
                vec![
                    (AgentId::new(0), started_row(Lineage::Start, started)),
                    (AgentId::new(0), system_row(system)),
                ]
            }
            Self::Birth(birth) => {
                let Birth {
                    child,
                    actor,
                    started,
                    kind: _,
                    system,
                    rows,
                } = birth;
                let (child, actor) = (*child, *actor);
                let task = birth
                    .task()
                    .map(|(from, task)| (child, posted(from, task.into())));
                birth
                    .command()
                    .map(|command| (actor, taken(command)))
                    .into_iter()
                    .chain(part(actor, rows.iter().cloned()))
                    .chain([(child, started_row(birth.lineage(), started))])
                    .chain(birth.heard().map(|row| (child, row)))
                    .chain(task)
                    .chain([(child, system_row(system))])
                    .collect()
            }
            Self::Post {
                posting: _,
                from,
                audience,
                to,
                text,
                rows,
            } => {
                let (from, audience) = (*from, *audience);
                let told = |&to| (to, posted(Sender::Agent { from, audience }, text.clone()));
                part(from, rows.iter().cloned())
                    .chain(to.iter().map(told))
                    .collect()
            }
            Self::Pay {
                agent,
                settles,
                rows,
                status,
                report,
                posting: _,
            } => settles
                .map(|(job, stopped)| (*agent, Control::JobSettled { job, stopped }.into()))
                .into_iter()
                .chain(part(*agent, rows.iter().cloned()))
                .chain([(*agent, status_row(status.clone()))])
                .chain(report.as_ref().map(|report| report_row(*agent, report)))
                .collect(),
            Self::Close {
                target,
                closed,
                report,
            } => closed_rows(closed)
                .chain(
                    report
                        .as_ref()
                        .map(|(why, _)| (*target, status_row(Status::Failed(why.clone())))),
                )
                .chain([(*target, Control::SessionClosed.into())])
                .chain(report.as_ref().map(|(_, told)| report_row(*target, told)))
                .collect(),
            Self::Dismiss {
                by,
                target,
                below,
                report,
            } => {
                let dismissed =
                    (below.iter().chain([target])).map(|&agent| (agent, Control::Dismissed.into()));
                match by {
                    Dismisser::Person { window, action } => {
                        let (window, action) = (window.clone(), *action);
                        std::iter::once((*target, Control::Asked { window, action }.into()))
                            .chain(dismissed)
                            .chain(report.as_ref().map(|told| report_row(*target, told)))
                            .collect()
                    }
                    Dismisser::Agent { agent, rows } => dismissed
                        .chain(part(*agent, rows.iter().cloned()))
                        .collect(),
                }
            }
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
                // The prompt folds by itself; the row says so to readers.
                .chain([
                    (*owner, system_row(system)),
                    (*owner, Transcript::Folded { from: 0 }.into()),
                ])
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
                received,
                pictures,
                rows,
                report,
            } => report
                .iter()
                .map(|_| (*agent, status_row(Status::Failed(Cause::Restarted))))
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
                    Transcript::Resumed {
                        turn: *turn,
                        note: note.clone(),
                        received: received.clone(),
                    }
                    .into(),
                )])
                .chain(
                    (pictures.iter())
                        .map(|picture| (*agent, Transcript::Attached(picture.clone()).into())),
                )
                .chain(part(*agent, rows.iter().cloned()))
                .chain(report.as_ref().map(|report| report_row(*agent, report)))
                .collect(),
        }
    }
}

fn part(
    agent: AgentId,
    rows: impl IntoIterator<Item = SideRow>,
) -> impl Iterator<Item = (AgentId, Record)> {
    rows.into_iter().map(move |row| (agent, row.into()))
}

fn started_row(lineage: Lineage, started: &Started) -> Record {
    Control::SessionStarted {
        lineage,
        started: started.clone(),
    }
    .into()
}

fn system_row(text: &str) -> Record {
    Transcript::System {
        text: text.to_owned(),
    }
    .into()
}

fn words(sender: Sender, text: String) -> Post {
    let pictures = Vec::new();
    Post {
        sender,
        text,
        pictures,
    }
}

fn posted(sender: Sender, text: String) -> Record {
    Control::Posted(words(sender, text)).into()
}

fn taken(id: PostId) -> Record {
    Control::Taken {
        posts: NonEmpty::one(id),
    }
    .into()
}

fn status_row(status: Status<FOValue>) -> Record {
    Control::Status { status }.into()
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
pub(crate) struct PreState<'a> {
    pub(crate) number: u64,
    pub(crate) stamp: u64,
    pub(crate) forest: &'a Forest,
    pub(crate) states: &'a BTreeMap<AgentId, ControlState>,
}

impl PreState<'_> {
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

    /// The parent that hears of `child`'s end: one that is owed a reply, and any of a reply.
    fn hearer(&self, child: AgentId, replied: bool) -> Result<Option<AgentId>, Refusal> {
        let parent = self.node(child)?.lineage.parent();
        let owes = self.state(child)?.mail().owes(parent);
        Ok(parent.filter(|_| replied || owes))
    }

    /// Whether a post of `author`'s may be told to `agent`, which ends a dismissal. Only its parent
    /// wakes one that is dismissed: not against the person's word, nor once dismissed itself.
    pub(crate) fn may_wake(&self, author: AgentId, agent: AgentId) -> bool {
        let life = |id| self.states.get(&id).map(|state| state.mail().life());
        let Some(Life::Dismissed { by_person }) = life(agent) else {
            return true;
        };
        let parent = (self.forest.get(agent)).and_then(|node| node.lineage.parent());
        !by_person
            && parent == Some(author)
            && !matches!(life(author), Some(Life::Dismissed { .. }))
    }

    fn node(&self, id: AgentId) -> Result<&Node, Refusal> {
        self.forest
            .get(id)
            .filter(|node| node.is_open())
            .ok_or_else(|| self.refuse(format!("agent {id} is unknown or closed")))
    }

    fn state(&self, id: AgentId) -> Result<&ControlState, Refusal> {
        self.states.get(&id).ok_or_else(|| {
            self.refuse(format!(
                "agent {id} has no control state: no line of this log started or bore it"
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

    /// `fields` of `act` name each pending post of `mail` exactly once.
    fn accounts_for(
        &self,
        act: &str,
        fields: &str,
        mail: &Mail,
        named: impl IntoIterator<Item = PostId>,
    ) -> Result<(), Refusal> {
        let mut named: Vec<_> = named.into_iter().collect();
        named.sort_unstable();
        let pending: Vec<_> = mail.pending().map(|(id, _)| id).collect();
        if named == pending {
            return Ok(());
        }
        Err(self.refuse(format!(
            "{act}: {fields} must name each pending post exactly once between them; they name {named:?}, and {pending:?} are pending"
        )))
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
}

fn stepped_node<'a>(
    delta: &'a mut ForestDelta,
    pre: &PreState<'_>,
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
    pre: &PreState<'_>,
    agent: AgentId,
) -> Result<&'a mut ControlState, Refusal> {
    Ok(match touched.entry(agent) {
        Entry::Occupied(state) => state.into_mut(),
        Entry::Vacant(vacant) => vacant.insert(pre.state(agent)?.clone()),
    })
}

/// An accepted line changes the folds of only the agents it touches.
#[derive(Default)]
pub(crate) struct LineEffect {
    pub(super) delta: ForestDelta,
    pub(crate) touched: BTreeMap<AgentId, ControlState>,
    /// The post that the line names.
    pub(super) posting: Option<PostingId>,
}

impl LineEffect {
    /// `agent`'s node and state, copied from `pre` when first touched.
    fn touch(
        &mut self,
        pre: &PreState<'_>,
        agent: AgentId,
    ) -> Result<(&mut Node, &mut ControlState), Refusal> {
        Ok((
            stepped_node(&mut self.delta, pre, agent)?,
            stepped_state(&mut self.touched, pre, agent)?,
        ))
    }

    fn post(
        &mut self,
        pre: &PreState<'_>,
        agent: AgentId,
        sender: Sender,
        text: String,
    ) -> Result<(), Refusal> {
        let (_, state) = self.touch(pre, agent)?;
        state
            .mail
            .enqueue(pre.number, words(sender, text))
            .map_err(|why| pre.refuse(format!("agent {agent}: {why}")))
    }

    /// Post `child`'s report to whoever hears of its end.
    fn report(
        &mut self,
        pre: &PreState<'_>,
        act: &str,
        child: AgentId,
        report: Option<&(AgentId, String)>,
        replied: bool,
    ) -> Result<(), Refusal> {
        let to = report.map(|(to, _)| *to);
        pre.expect(act, "report", &to, &pre.hearer(child, replied)?)?;
        report.map_or(Ok(()), |(parent, text)| {
            self.post(pre, *parent, Sender::Report { child }, text.clone())
        })
    }

    /// Close `agent`, which fails with `why` when it owed a reply.
    fn seal(
        &mut self,
        pre: &PreState<'_>,
        agent: AgentId,
        why: Option<Cause>,
    ) -> Result<(), Refusal> {
        let (node, state) = self.touch(pre, agent)?;
        if node.lineage == Lineage::Start {
            return Err(pre.refuse("the first agent is never closed"));
        }
        state.mail.close(pre.number, why);
        state.listening = None;
        state.schedules.clear();
        state.pins.clear();
        state.proposal = None;
        node.end = End::Closed(pre.number);
        node.epoch = pre.number;
        Ok(())
    }

    /// Close `agents` as ended.
    fn seal_ended(&mut self, pre: &PreState<'_>, agents: &[AgentId]) -> Result<(), Refusal> {
        agents.iter().try_for_each(|&agent| {
            let parent = pre.node(agent)?.lineage.parent();
            let owes = pre.state(agent)?.mail().owes(parent);
            self.seal(pre, agent, owes.then_some(Cause::Ended))
        })
    }

    /// Dismiss `agent`, which stays open.
    fn dismiss(
        &mut self,
        pre: &PreState<'_>,
        agent: AgentId,
        by_person: bool,
    ) -> Result<(), Refusal> {
        let (node, state) = self.touch(pre, agent)?;
        if node.lineage == Lineage::Start {
            return Err(pre.refuse("the first agent is never dismissed"));
        }
        let parent = node.lineage.parent();
        state.mail.dismiss(pre.number, parent, by_person);
        state.proposal = None;
        Ok(())
    }

    /// Add `child` to the forest, under `root`.
    fn newborn(
        &mut self,
        pre: &PreState<'_>,
        child: AgentId,
        lineage: Lineage,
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
                lineage,
                root,
                birth: pre.number,
                last: pre.number,
                epoch: pre.number,
                end: End::Open,
            },
        );
        let _ = self.touched.insert(
            child,
            ControlState::open(started.selected.clone(), &started.name),
        );
        Ok(())
    }

    /// A birth: a fresh child of an older, open actor.
    fn birth(&mut self, pre: &PreState<'_>, birth: &Birth) -> Result<(), Refusal> {
        let Birth {
            child,
            actor,
            started,
            kind,
            ..
        } = birth;
        let (child, actor) = (*child, *actor);
        let root = pre.node(actor)?.root;
        if actor >= child {
            return Err(pre.refuse(format!(
                "a birth needs an actor older than its child, not agent {actor} for agent {child}"
            )));
        }
        // A helper stays in its actor's tree; a human's child starts its own.
        let root = birth.lineage().parent().map_or(child, |_| root);
        self.newborn(pre, child, birth.lineage(), started, root)?;
        let _ = self.touch(pre, actor)?;
        match kind {
            BirthKind::Helper { .. } => {}
            BirthKind::Listener(on) => {
                let born = self.touched.get_mut(&child).expect("just born");
                born.listening = Some(Listening::clone(on));
            }
            BirthKind::New { command } | BirthKind::Branch { command } => {
                let pending = pre
                    .state(actor)?
                    .mail()
                    .post(*command)
                    .map(|post| &post.sender);
                let ((
                    BirthKind::Branch { .. },
                    Some(Sender::Command(AgentCommand::Branch { name })),
                )
                | (BirthKind::New { .. }, Some(Sender::Command(AgentCommand::New { name })))) =
                    (kind, pending)
                else {
                    return Err(pre.refuse(format!(
                        "birth: field `command` is {}, which is not the pending command that births this agent",
                        command.get()
                    )));
                };
                if name.as_ref().is_some_and(|name| *name != started.name) {
                    return Err(pre.refuse("the birth name differs from the requested name"));
                }
                let parent = pre.node(actor)?.lineage.parent();
                let state = self.touched.get_mut(&actor).expect("just touched");
                state
                    .mail
                    .take_one(*command, parent)
                    .map_err(|why| pre.refuse(format!("agent {actor}: {why}")))?;
            }
        }
        birth.task().map_or(Ok(()), |(from, task)| {
            self.post(pre, child, from, task.into())
        })
    }

    /// Rows with no control among them leave the agent's state untouched, so
    /// they need none.
    fn local(
        &mut self,
        pre: &PreState<'_>,
        agent: AgentId,
        rows: &NonEmpty<LocalRow>,
    ) -> Result<(), Refusal> {
        let node = stepped_node(&mut self.delta, pre, agent)?;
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

    fn decide(&mut self, pre: &PreState<'_>, decision: &Decision) -> Result<(), Refusal> {
        match decision {
            Decision::Start { started, .. } => {
                let root = AgentId::new(0);
                self.newborn(pre, root, Lineage::Start, started, root)
            }
            Decision::Birth(birth) => self.birth(pre, birth),
            Decision::Post {
                posting,
                from,
                audience,
                to,
                text,
                rows,
            } => {
                if to.contains(from) {
                    return Err(pre.refuse("a post is not posted to its author"));
                }
                if let Some(asleep) = to.iter().find(|&&to| !pre.may_wake(*from, to)) {
                    return Err(pre.refuse(format!(
                        "agent {asleep} was dismissed, and agent {from} may not wake it"
                    )));
                }
                if !rows.is_empty() {
                    let _ = self.touch(pre, *from)?;
                }
                self.posting = Some(*posting);
                let (from, audience) = (*from, *audience);
                let agent = || Sender::Agent { from, audience };
                (to.iter()).try_for_each(|&to| self.post(pre, to, agent(), text.clone()))
            }
            Decision::Pay {
                agent,
                settles,
                rows: _,
                status,
                report,
                posting,
            } => {
                let parent = pre.node(*agent)?.lineage.parent();
                let mail = pre.state(*agent)?.mail();
                if parent.is_none() && mail.answering().is_none() {
                    return Err(pre.refuse("a root may reply only to a taken, unanswered seed"));
                }
                let (_, state) = self.touch(pre, *agent)?;
                if let Some((job, stopped)) = *settles {
                    let settled = LocalControl::JobSettled { job, stopped };
                    (state.mail.step_local(pre.number, parent, &settled))
                        .map_err(|why| pre.refuse(format!("agent {agent}: {why}")))?;
                }
                // A helper's wakeups, booked and pending, go with its debt, unless it was only stopped.
                let retires = parent.is_some() && !matches!(status, Status::Stopped);
                state.mail.pay(pre.number, retires, status.clone());
                if retires {
                    state.schedules.clear();
                }
                let replied = matches!(status, Status::Replied(_));
                self.posting = *posting;
                self.report(pre, "payment", *agent, report.as_ref(), replied)
            }
            Decision::Close {
                target,
                closed,
                report,
            } => {
                let _ = pre.node(*target)?;
                pre.expect("close", "closed", closed, &pre.below(*target))?;
                self.seal_ended(pre, closed)?;
                self.seal(pre, *target, report.as_ref().map(|(why, _)| why.clone()))?;
                let told = report.as_ref().map(|(_, told)| told);
                self.report(pre, "close", *target, told, false)
            }
            Decision::Dismiss {
                by,
                target,
                below,
                report,
            } => {
                let node = pre.node(*target)?;
                if let Dismisser::Agent { agent, rows: _ } = by {
                    let epoch = pre.node(*agent)?.epoch;
                    if node.lineage.parent() != Some(*agent) || node.birth <= epoch {
                        return Err(pre.refuse(
                            "an agent dismisses only an open direct helper born in its current epoch",
                        ));
                    }
                    pre.expect("dismissal", "report", report, &None)?;
                    let _ = self.touch(pre, *agent)?;
                } else {
                    self.report(pre, "dismissal", *target, report.as_ref(), false)?;
                }
                pre.expect("dismissal", "below", below, &pre.below(*target))?;
                (below.iter().chain([target]))
                    .try_for_each(|&agent| self.dismiss(pre, agent, by.is_person()))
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
                        sender: Sender::Command(AgentCommand::Clear),
                        ..
                    })
                ) {
                    return Err(pre.refuse("clear: field `command` names no pending /clear"));
                }
                if parent.is_some() && mail.answering().is_some() {
                    return Err(pre.refuse("a clear requires no taken parent request"));
                }
                pre.expect("clear", "closed", closed, &pre.below(*owner))?;
                if withdrawn.iter().any(|&id| {
                    mail.post(id)
                        .is_some_and(|post| Mail::by_parent(parent, post))
                }) {
                    return Err(pre.refuse(
                        "clear: field `withdrawn` names a request of the owner's parent, which is owed a reply that a clear does not pay",
                    ));
                }
                self.seal_ended(pre, closed)?;
                let (node, state) = self.touch(pre, *owner)?;
                node.epoch = pre.number;
                state.schedules.clear();
                state.pins.clear();
                state.proposal = None;
                state.mail.clear_epoch(*command, withdrawn).map_err(|why| {
                    pre.refuse(format!("clear: field `withdrawn`: agent {owner}: {why}"))
                })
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
                self.seal_ended(pre, closed)?;
                let (node, state) = self.touch(pre, *owner)?;
                node.epoch = pre.number;
                state.mail.withdraw(withdrawn).map_err(|why| {
                    pre.refuse(format!("rebind: field `withdrawn`: agent {owner}: {why}"))
                })
            }
            Decision::Fire {
                agent,
                label,
                booking,
                next_unix_ms,
                wakeup,
            } => {
                let _ = pre.node(*agent)?;
                let (_, current, schedule) = pre.booking(*agent, label)?;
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
                turn: _,
                interrupted,
                imported,
                discarded,
                reserved,
                note: _,
                received: _,
                pictures: _,
                rows: _,
                report,
            } => {
                let parent = pre.node(*agent)?.lineage.parent();
                let mail = pre.state(*agent)?.mail();
                if reserved.is_some_and(|id| {
                    !matches!(
                        mail.post(id),
                        Some(Post {
                            sender: Sender::Seed(_) | Sender::Server,
                            ..
                        })
                    )
                }) {
                    return Err(pre
                        .refuse("opening: field `reserved` names no pending seed or server post"));
                }
                pre.accounts_for(
                    "opening",
                    "field `imported`, field `discarded` and field `reserved`",
                    mail,
                    imported.iter().chain(discarded).chain(reserved).copied(),
                )?;
                let (_, state) = self.touch(pre, *agent)?;
                state
                    .mail
                    .reopen(pre.number, parent, *interrupted, imported, discarded)
                    .map_err(|why| pre.refuse(format!("agent {agent}: {why}")))?;
                self.report(pre, "opening", *agent, report.as_ref(), false)
            }
        }
    }
}
