//! A line is what its decision writes. A decision builds its flat line from the
//! pre-state; the log accepts a line only if a decision rebuilds it exactly, or
//! if it is a local line of rows that no decision owns. No I/O, and no mutation
//! of the pre-state.

use super::context::Context;
use super::forest::{End, ForestDelta, Node};
use super::log::shared_encoding;
use super::{
    AgentId, Cause, Control, ControlState, Forest, Inherited, Life, Lineage, Locus, Mail, NonEmpty,
    Post, PostId, Record, Recorded, Schedule, SeedKind, Sender, Seq, Started, Status, Sum,
    Transcript, Verb,
};
use genai::chat::{ChatMessage, ChatRole};
use ral_core::data::FOValue;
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

type Row<'a> = (AgentId, &'a Record);

/// A whole line, flat: each row with the agent it belongs to, in physical order.
pub(super) type Entries = NonEmpty<(AgentId, Record)>;

fn rows(line: &Entries) -> Vec<Row<'_>> {
    line.iter().map(|(agent, row)| (*agent, row)).collect()
}

/// The state a line is accepted against.
pub(super) struct Pre<'a> {
    pub(super) number: u64,
    pub(super) stamp: u64,
    pub(super) forest: &'a Forest,
    pub(super) states: &'a BTreeMap<AgentId, ControlState>,
    /// The transcript of [`Decision::context_agent`], when the decision has one.
    pub(super) context: Option<&'a Context>,
}

impl Pre<'_> {
    fn refuse(&self, why: impl Into<String>) -> Refusal {
        Refusal::at(Seq::new(self.number, 0), why)
    }

    fn open(&self, id: AgentId) -> Result<&Node, Refusal> {
        self.forest
            .get(id)
            .filter(|node| node.is_open())
            .ok_or_else(|| self.refuse(format!("agent {id} is unknown or closed")))
    }

    fn state(&self, id: AgentId) -> Result<&ControlState, Refusal> {
        self.states.get(&id).ok_or_else(|| {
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
        let (booking, schedule) = booked(state, label)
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
}

/// What accepting a line does to the folds.
pub(super) struct Stepped {
    pub(super) states: BTreeMap<AgentId, ControlState>,
    pub(super) delta: ForestDelta,
    /// The given line's encoding, when acceptance had to compute it.
    pub(super) body: Option<Vec<u8>>,
}

/// One act of the run. Its parameters are canonical: each `Option` is `Some`
/// exactly when [`Self::entries`] writes it, so `entries` is injective and
/// [`Self::of`] is its inverse.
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
        rows: Vec<Record>,
    },
    Hatch {
        child: AgentId,
        started: Started,
        command: PostId,
        inherited: Option<Inherited>,
        system: String,
        rows: Vec<Record>,
    },
    Message {
        actor: AgentId,
        target: AgentId,
        text: String,
        rows: Vec<Record>,
    },
    /// A payment, or a root's reply.
    Pay {
        agent: AgentId,
        status: Status<FOValue>,
        report: Option<String>,
    },
    Close {
        target: AgentId,
        taken: Option<PostId>,
        owed: Option<(Cause, String)>,
    },
    Dismiss {
        actor: AgentId,
        helper: AgentId,
        rows: Vec<Record>,
    },
    Clear {
        owner: AgentId,
        command: PostId,
    },
    Rebind {
        owner: AgentId,
        system: String,
    },
    Fire {
        agent: AgentId,
        label: String,
        next: Option<u64>,
        wakeup: Option<String>,
    },
    Stage(NonEmpty<(AgentId, SeedKind, String)>),
    Open {
        agent: AgentId,
        reserved: Option<PostId>,
        note: ChatMessage,
        rows: Vec<Record>,
        report: Option<String>,
    },
}

impl Decision {
    /// A fire of `label`'s current booking, posting `text` unless a wakeup is pending.
    pub(crate) fn fire(
        agent: AgentId,
        state: &ControlState,
        label: &str,
        next: Option<u64>,
        text: String,
    ) -> Option<Self> {
        let (booking, _) = booked(state, label)?;
        Some(Self::Fire {
            agent,
            label: label.into(),
            next,
            wakeup: (!wakeup_pending(state, booking)).then_some(text),
        })
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Found { .. } => "found",
            Self::Spawn { .. } => "spawn",
            Self::Hatch { .. } => "hatch",
            Self::Message { .. } => "message",
            Self::Pay { .. } => "payment",
            Self::Close { .. } => "close",
            Self::Dismiss { .. } => "dismissal",
            Self::Clear { .. } => "clear",
            Self::Rebind { .. } => "rebind",
            Self::Fire { .. } => "fire",
            Self::Stage(_) => "stage",
            Self::Open { .. } => "opening",
        }
    }

    /// The agents this decision names; the rest of its participants follow from the pre-state.
    pub(super) fn agents(&self) -> Vec<AgentId> {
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

    /// The agent whose transcript the line needs, if any: the actor of a birth
    /// that inherits, the owner of a clear or rebind, the agent of an opening.
    /// Every other transcript row of a decision opens a fresh agent's.
    pub(super) fn context_agent(&self) -> Option<AgentId> {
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

    /// The flat line this decision writes at `pre`, accepted, with its effect on the folds.
    pub(super) fn line(&self, pre: &Pre<'_>) -> Result<(Entries, Stepped), Refusal> {
        let line = self.entries(pre)?;
        let stepped = accept(&rows(&line), pre)?;
        Ok((line, stepped))
    }

    /// The flat line this decision writes at `pre`, before acceptance. Only
    /// tests, to tell a refused parameter from a refused line, call it directly.
    pub(super) fn entries(&self, pre: &Pre<'_>) -> Result<Entries, Refusal> {
        self.require(pre)?;
        let state = |id: AgentId| &pre.states[&id];
        let line: Vec<_> = match self {
            Self::Found { started, system } => {
                part(AgentId::new(0), birth(started, None, None, system)).collect()
            }
            Self::Spawn {
                child,
                started,
                task,
                inherited,
                system,
                rows,
            } => {
                let actor = actor(started);
                let task = Post {
                    sender: Sender::Agent { from: actor },
                    text: task.clone(),
                };
                let born = birth(started, Some(task), inherited.as_ref(), system);
                part(actor, rows.iter().cloned())
                    .chain(part(*child, born))
                    .collect()
            }
            Self::Hatch {
                child,
                started,
                command,
                inherited,
                system,
                rows,
            } => {
                let taken = iter::once(Record::Control(take(*command)));
                let born = birth(started, None, inherited.as_ref(), system);
                part(actor(started), taken.chain(rows.iter().cloned()))
                    .chain(part(*child, born))
                    .collect()
            }
            Self::Message {
                actor,
                target,
                text,
                rows,
            } => part(*actor, rows.iter().cloned())
                .chain([(*target, post(Sender::Agent { from: *actor }, text.clone()))])
                .collect(),
            Self::Pay {
                agent,
                status,
                report,
            } => {
                let payer = state(*agent);
                let settled = payer.mail().parent().into_iter().flat_map(|_| {
                    payer.unschedule_all().chain(ControlState::withdraw(
                        payer.mail().pending().filter_map(|(id, post)| {
                            matches!(post.sender, Sender::Wakeup { .. }).then_some(id)
                        }),
                    ))
                });
                let paid = iter::once(Control::Status {
                    status: status.clone(),
                })
                .chain(settled)
                .map(Record::Control);
                part(*agent, paid)
                    .chain(reported(payer, *agent, report.as_deref()))
                    .collect()
            }
            Self::Close {
                target,
                taken,
                owed,
            } => {
                let owner = state(*target);
                let why = owed.as_ref().map_or(Cause::Ended, |(why, _)| why.clone());
                let report = owed.as_ref().map(|(_, text)| text.as_str());
                close_descendants(pre, *target, false)
                    .chain(part(*target, owner.close_line(why, *taken)))
                    .chain(reported(owner, *target, report))
                    .collect()
            }
            Self::Dismiss {
                actor,
                helper,
                rows,
            } => {
                let dismissed = iter::once(Record::Control(Control::Dismissed { helper: *helper }));
                close_descendants(pre, *helper, true)
                    .chain(part(*actor, dismissed.chain(rows.iter().cloned())))
                    .collect()
            }
            Self::Clear { owner, command } => {
                let cleared = state(*owner);
                let owner_rows = iter::once(take(*command))
                    .chain(cleared.stopped_job())
                    .chain([Control::Cleared])
                    .chain(epoch_withdrawals(pre.forest, *owner, cleared, true))
                    .chain(cleared.unschedule_all())
                    .map(Record::Control)
                    .chain([Transcript::Cleared.into()]);
                close_descendants(pre, *owner, false)
                    .chain(part(*owner, owner_rows))
                    .collect()
            }
            Self::Rebind { owner, system } => {
                let owner_rows = iter::once(Control::Rebound)
                    .chain(epoch_withdrawals(pre.forest, *owner, state(*owner), false))
                    .map(Record::Control)
                    .chain([Transcript::System {
                        text: system.clone(),
                    }
                    .into()]);
                close_descendants(pre, *owner, false)
                    .chain(part(*owner, owner_rows))
                    .collect()
            }
            Self::Fire {
                agent,
                label,
                next,
                wakeup,
            } => {
                let (_, booking, _) = pre.booking(*agent, label)?;
                let fired = Record::Control(Control::Fired {
                    label: label.clone(),
                    booking,
                    next_unix_ms: *next,
                });
                let posts = wakeup
                    .iter()
                    .map(|text| post(Sender::Wakeup { booking }, text.clone()));
                part(*agent, posts.chain([fired])).collect()
            }
            Self::Stage(seeds) => seeds
                .iter()
                .map(|(agent, kind, text)| (*agent, post(Sender::Seed(*kind), text.clone())))
                .collect(),
            Self::Open {
                agent,
                reserved,
                note,
                rows,
                report,
            } => {
                let opened = state(*agent);
                let (interrupted, imported, discarded) = opening_mail(opened, *reserved);
                let imported_note = Transcript::Import {
                    turn: pre.context_of(*agent)?.next_id(),
                    message: note.clone(),
                };
                let owner_rows = opened
                    .stopped_job()
                    .into_iter()
                    .chain(opened.mail().owes().then_some(Control::Status {
                        status: Status::Failed(Cause::Restarted),
                    }))
                    .chain([Control::SessionResumed {
                        interrupted,
                        imported,
                    }])
                    .chain(ControlState::withdraw(discarded))
                    .map(Record::Control)
                    .chain([imported_note.into()])
                    .chain(rows.iter().cloned());
                part(*agent, owner_rows)
                    .chain(reported(opened, *agent, report.as_deref()))
                    .collect()
            }
        };
        Ok(NonEmpty::collect(line).expect("a decision line has rows"))
    }

    /// Every precondition on the parameters, against the pre-state.
    fn require(&self, pre: &Pre<'_>) -> Result<(), Refusal> {
        if matches!(self, Self::Found { .. }) != (pre.number == 1) {
            return Err(pre.refuse("line 1, and only line 1, founds the run"));
        }
        let context = self
            .context_agent()
            .map(|agent| pre.context_of(agent))
            .transpose()?;
        match self {
            Self::Found { started, .. } => {
                if !matches!(started.lineage, Lineage::Found { .. }) {
                    return Err(pre.refuse("the founding agent has Found lineage"));
                }
                fresh(pre, AgentId::new(0))
            }
            Self::Spawn {
                child,
                started,
                inherited,
                rows,
                ..
            } => {
                let Lineage::Helper { parent } = started.lineage else {
                    return Err(pre.refuse("a spawn births a helper: its lineage names the parent"));
                };
                born(pre, *child, parent, inherited.as_ref().zip(context))?;
                presentation(pre, rows)
            }
            Self::Hatch {
                child,
                started,
                command,
                inherited,
                rows,
                ..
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
                born(pre, *child, actor, inherited.as_ref().zip(context))?;
                let pending = pre
                    .state(actor)?
                    .mail()
                    .post(*command)
                    .map(|post| &post.sender);
                let ((true, Some(Sender::Command(Verb::Branch { name })))
                | (false, Some(Sender::Command(Verb::New { name })))) = (branch, pending)
                else {
                    return Err(pre.refuse(format!(
                        "post {} is not the pending command that hatches this agent",
                        command.get()
                    )));
                };
                if name.as_ref().is_some_and(|name| *name != started.name) {
                    return Err(pre.refuse("the hatch name differs from the requested name"));
                }
                presentation(pre, rows)
            }
            Self::Message {
                actor,
                target,
                rows,
                ..
            } => {
                pre.open(*actor).map(drop)?;
                pre.open(*target).map(drop)?;
                if actor == target {
                    return Err(pre.refuse("a message needs two distinct endpoints"));
                }
                presentation(pre, rows)
            }
            Self::Pay { agent, report, .. } => {
                let mail = pre.state(*agent)?.mail();
                if mail.parent().is_none() && !mail.answering() {
                    return Err(pre.refuse(
                        "a root may reply only to a taken, unanswered seed, without a report",
                    ));
                }
                owed_report(pre, report.is_some(), mail)
            }
            Self::Close {
                target,
                taken,
                owed,
            } => {
                let mail = pre.state(*target)?.mail();
                if owed.is_some() != mail.owes() {
                    return Err(pre.refuse(if mail.owes() {
                        "a closing agent that owes a reply carries its failure and report"
                    } else {
                        "no debt authorizes a closing failure or report"
                    }));
                }
                if taken.is_some_and(|id| {
                    !matches!(
                        mail.post(id),
                        Some(Post {
                            sender: Sender::Command(Verb::Close),
                            ..
                        })
                    )
                }) {
                    return Err(pre.refuse("only a self-close may take its pending /close"));
                }
                subtree_held(pre, *target)
            }
            Self::Dismiss {
                actor,
                helper,
                rows,
            } => {
                let epoch = pre.open(*actor)?.epoch;
                let child = pre.open(*helper)?;
                if child.lineage.parent() != Some(*actor) || child.birth <= epoch {
                    return Err(pre.refuse(
                        "dismissal needs an open direct helper born in the actor's current epoch",
                    ));
                }
                presentation(pre, rows)?;
                subtree_held(pre, *helper)
            }
            Self::Clear { owner, command } => {
                let pending = pre.state(*owner)?.mail().post(*command);
                if !matches!(
                    pending,
                    Some(Post {
                        sender: Sender::Command(Verb::Clear),
                        ..
                    })
                ) {
                    return Err(pre.refuse("a clear must take its pending /clear"));
                }
                subtree_held(pre, *owner)
            }
            Self::Rebind { owner, .. } => {
                if pre.state(*owner)?.mail().parent().is_some() {
                    return Err(pre.refuse("only a human root can rebind"));
                }
                subtree_held(pre, *owner)
            }
            Self::Fire {
                agent,
                label,
                next,
                wakeup,
            } => {
                let (state, booking, schedule) = pre.booking(*agent, label)?;
                if next.is_some() && schedule.cron.is_none() {
                    return Err(pre.refuse(
                        "only a recurring booking has a successor; a one-shot booking, or a cron with no later time, is consumed",
                    ));
                }
                if next.is_some_and(|time| time <= pre.stamp) {
                    return Err(pre.refuse("a successor must be after the line's time"));
                }
                if wakeup.is_some() == wakeup_pending(state, booking) {
                    return Err(pre.refuse(
                        "a fire posts exactly one wakeup unless that booking already has one pending",
                    ));
                }
                Ok(())
            }
            Self::Stage(seeds) => {
                let mut seen = BTreeSet::new();
                for (agent, _, _) in seeds {
                    if pre.open(*agent)?.lineage.parent().is_some() || !seen.insert(*agent) {
                        return Err(pre.refuse(
                            "a stage posts one seed to each distinct, open human root and nothing else",
                        ));
                    }
                }
                Ok(())
            }
            Self::Open {
                agent,
                reserved,
                note,
                rows,
                report,
            } => {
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
                    return Err(pre.refuse("the reserved post must be a pending seed"));
                }
                if note.role != ChatRole::User {
                    return Err(pre.refuse("the opening note must be a user message"));
                }
                let (_, imported, discarded) = opening_mail(state, *reserved);
                if !opens(state, &imported, &discarded) {
                    return Err(pre.refuse("an opening must settle or import something"));
                }
                owed_report(pre, report.is_some(), mail)?;
                presentation(pre, rows)
            }
        }
    }

    /// The decision `line` is read as, or `None` for a local line. The first
    /// rung whose deciding record the line holds reads it; the rebuild in
    /// [`accept`] settles whether it is that decision.
    fn of(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Option<Self>, Refusal> {
        RUNGS
            .iter()
            .find_map(|rung| rung(line, pre).transpose())
            .transpose()
    }
}

type Rung = fn(&[Row<'_>], &Pre<'_>) -> Result<Option<Decision>, Refusal>;

/// In search order, each keyed by its deciding record.
const RUNGS: [Rung; 10] = [
    read_birth,
    |line, _| Ok(read_dismissal(line)),
    read_clear,
    read_rebind,
    read_opening,
    |line, _| Ok(read_fire(line)),
    |line, _| Ok(read_stage(line)),
    |line, _| Ok(read_close(line)),
    |line, _| Ok(read_payment(line)),
    |line, _| Ok(read_message(line)),
];

fn read_birth(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Option<Decision>, Refusal> {
    let Some((child, started)) = find(line, |row| {
        let Control::SessionStarted(started) = control(row)? else {
            return None;
        };
        Some(started)
    }) else {
        return Ok(None);
    };
    let mine = || rows_of(line, child);
    let system = mine()
        .find_map(system)
        .map(str::to_owned)
        .ok_or_else(|| pre.refuse("a birth ends in its System prompt"))?;
    let inherited = mine().find_map(|row| {
        let Record::Transcript(Transcript::Inherited { turns, evictions }) = row else {
            return None;
        };
        Some(Inherited {
            turns: turns.clone(),
            evictions: evictions.clone(),
        })
    });
    let started = started.clone();
    Ok(Some(match started.lineage {
        Lineage::Found { .. } => Decision::Found { started, system },
        Lineage::Helper { parent } => Decision::Spawn {
            child,
            task: mine()
                .find_map(|row| {
                    let Post {
                        sender: Sender::Agent { .. },
                        text,
                    } = posted(row)?
                    else {
                        return None;
                    };
                    Some(text.clone())
                })
                .ok_or_else(|| pre.refuse("a spawn posts the parent's task exactly once"))?,
            rows: rows_of(line, parent).cloned().collect(),
            started,
            inherited,
            system,
        },
        Lineage::New { actor } | Lineage::Branch { actor } => {
            let mut actor_rows = rows_of(line, actor);
            Decision::Hatch {
                child,
                command: taking(actor_rows.next(), pre, "a hatch")?,
                rows: actor_rows.cloned().collect(),
                started,
                inherited,
                system,
            }
        }
    }))
}

fn read_dismissal(line: &[Row<'_>]) -> Option<Decision> {
    find(line, |row| {
        let Control::Dismissed { helper } = control(row)? else {
            return None;
        };
        Some(*helper)
    })
    .map(|(actor, helper)| Decision::Dismiss {
        actor,
        helper,
        rows: rows_of(line, actor).skip(1).cloned().collect(),
    })
}

fn read_clear(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Option<Decision>, Refusal> {
    let Some(owner) = who(line, |control| matches!(control, Control::Cleared)) else {
        return Ok(None);
    };
    Ok(Some(Decision::Clear {
        owner,
        command: taking(rows_of(line, owner).next(), pre, "a clear")?,
    }))
}

fn read_rebind(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Option<Decision>, Refusal> {
    let Some(owner) = who(line, |control| matches!(control, Control::Rebound)) else {
        return Ok(None);
    };
    Ok(Some(Decision::Rebind {
        owner,
        system: rows_of(line, owner)
            .find_map(system)
            .map(str::to_owned)
            .ok_or_else(|| pre.refuse("a rebind ends in its new System prompt"))?,
    }))
}

fn read_opening(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Option<Decision>, Refusal> {
    let Some((agent, imported)) = find(line, |row| {
        let Control::SessionResumed { imported, .. } = control(row)? else {
            return None;
        };
        Some(imported)
    }) else {
        return Ok(None);
    };
    let mine: Vec<_> = rows_of(line, agent).collect();
    let discarded: Vec<PostId> = mine
        .iter()
        .filter_map(|row| {
            let Control::Withdrawn { posts } = control(row)? else {
                return None;
            };
            Some(posts.iter().copied())
        })
        .flatten()
        .collect();
    let reserved = pre
        .state(agent)?
        .mail()
        .pending()
        .find(|(id, post)| {
            matches!(post.sender, Sender::Seed(_))
                && !imported.contains(id)
                && !discarded.contains(id)
        })
        .map(|(id, _)| id);
    let mut after = mine.into_iter().skip_while(|row| !is_import(row));
    let Some(Record::Transcript(Transcript::Import { message, .. })) = after.next() else {
        return Err(pre.refuse("an opening imports its note"));
    };
    Ok(Some(Decision::Open {
        agent,
        reserved,
        note: message.clone(),
        rows: after.cloned().collect(),
        report: report_by(line, agent),
    }))
}

fn read_fire(line: &[Row<'_>]) -> Option<Decision> {
    find(line, |row| {
        let Control::Fired {
            label,
            next_unix_ms,
            ..
        } = control(row)?
        else {
            return None;
        };
        Some((label, *next_unix_ms))
    })
    .map(|(agent, (label, next))| Decision::Fire {
        agent,
        label: label.clone(),
        next,
        wakeup: rows_of(line, agent).find_map(|row| {
            let Post {
                sender: Sender::Wakeup { .. },
                text,
            } = posted(row)?
            else {
                return None;
            };
            Some(text.clone())
        }),
    })
}

fn read_stage(line: &[Row<'_>]) -> Option<Decision> {
    let seeds = line.iter().filter_map(|&(agent, row)| {
        let Post {
            sender: Sender::Seed(kind),
            text,
        } = posted(row)?
        else {
            return None;
        };
        Some((agent, *kind, text.clone()))
    });
    NonEmpty::collect(seeds).map(Decision::Stage)
}

fn read_close(line: &[Row<'_>]) -> Option<Decision> {
    let &(target, _) = line
        .iter()
        .rev()
        .find(|(_, row)| matches!(control(row), Some(Control::SessionClosed)))?;
    let why = rows_of(line, target).find_map(|row| {
        let Control::Status {
            status: Status::Failed(why),
        } = control(row)?
        else {
            return None;
        };
        Some(why.clone())
    });
    Some(Decision::Close {
        target,
        taken: rows_of(line, target).next().and_then(single_take),
        owed: why.map(|why| (why, report_by(line, target).unwrap_or_default())),
    })
}

fn read_payment(line: &[Row<'_>]) -> Option<Decision> {
    find(line, |row| {
        let Control::Status { status } = control(row)? else {
            return None;
        };
        Some(status)
    })
    .map(|(agent, status)| Decision::Pay {
        agent,
        status: status.clone(),
        report: report_by(line, agent),
    })
}

fn read_message(line: &[Row<'_>]) -> Option<Decision> {
    find(line, |row| {
        let Post {
            sender: Sender::Agent { from },
            text,
        } = posted(row)?
        else {
            return None;
        };
        Some((*from, text))
    })
    .map(|(target, (actor, text))| Decision::Message {
        actor,
        target,
        text: text.clone(),
        rows: rows_of(line, actor).cloned().collect(),
    })
}

fn find<'a, T>(
    line: &'a [Row<'a>],
    pick: impl Fn(&'a Record) -> Option<T>,
) -> Option<(AgentId, T)> {
    line.iter()
        .find_map(|&(agent, row)| pick(row).map(|found| (agent, found)))
}

/// The first agent with a control row satisfying `is`.
fn who(line: &[Row<'_>], is: impl Fn(&Control) -> bool) -> Option<AgentId> {
    find(line, |row| is(control(row)?).then_some(())).map(|(agent, ())| agent)
}

fn rows_of<'a>(line: &'a [Row<'a>], agent: AgentId) -> impl Iterator<Item = &'a Record> {
    line.iter()
        .filter(move |(owner, _)| *owner == agent)
        .map(|&(_, row)| row)
}

fn control(row: &Record) -> Option<&Control> {
    let Record::Control(control) = row else {
        return None;
    };
    Some(control)
}

fn posted(row: &Record) -> Option<&Post> {
    let Control::Posted(post) = control(row)? else {
        return None;
    };
    Some(post)
}

fn system(row: &Record) -> Option<&str> {
    let Record::Transcript(Transcript::System { text }) = row else {
        return None;
    };
    Some(text)
}

fn is_import(row: &Record) -> bool {
    matches!(row, Record::Transcript(Transcript::Import { .. }))
}

fn single_take(row: &Record) -> Option<PostId> {
    let Control::Taken { posts } = control(row)? else {
        return None;
    };
    Some(posts.first)
}

fn taking(row: Option<&Record>, pre: &Pre<'_>, what: &str) -> Result<PostId, Refusal> {
    row.and_then(single_take)
        .ok_or_else(|| pre.refuse(format!("{what} opens by taking its pending command")))
}

/// The text of the report `child` posts to its parent on this line.
fn report_by(line: &[Row<'_>], child: AgentId) -> Option<String> {
    line.iter().find_map(|&(_, row)| {
        let Post {
            sender: Sender::Report { child: from },
            text,
        } = posted(row)?
        else {
            return None;
        };
        (*from == child).then(|| text.clone())
    })
}

fn booked<'a>(state: &'a ControlState, label: &str) -> Option<(u64, &'a Schedule)> {
    state
        .schedules()
        .bookings()
        .find_map(|(name, booking, schedule)| (name == label).then_some((booking, schedule)))
}

fn wakeup_pending(state: &ControlState, booking: u64) -> bool {
    state
        .mail()
        .pending()
        .any(|(_, post)| post.sender == Sender::Wakeup { booking })
}

fn actor(started: &Started) -> AgentId {
    started
        .lineage
        .actor()
        .expect("require checked that the birth has an actor")
}

fn fresh(pre: &Pre<'_>, id: AgentId) -> Result<(), Refusal> {
    if pre.forest.get(id).is_some() || id.get().checked_add(1).is_none() {
        return Err(pre.refuse(format!(
            "the birth ID {id} is already used or exhausts the agent ID space"
        )));
    }
    Ok(())
}

/// A birth: a fresh child of an older, open actor, whose inheritance it witnesses.
fn born(
    pre: &Pre<'_>,
    child: AgentId,
    actor: AgentId,
    inherited: Option<(&Inherited, &Context)>,
) -> Result<(), Refusal> {
    fresh(pre, child)?;
    pre.open(actor).map(drop)?;
    if actor >= child {
        return Err(pre.refuse(format!(
            "a birth needs an actor older than its child, not agent {actor} for agent {child}"
        )));
    }
    if let Some((inherited, context)) = inherited
        && (context.linked() != inherited.turns || context.evictions() != inherited.evictions)
    {
        return Err(pre.refuse(format!(
            "the inheritance is not the exact snapshot of agent {actor}'s linked rows and evictions"
        )));
    }
    Ok(())
}

fn presentation(pre: &Pre<'_>, rows: &[Record]) -> Result<(), Refusal> {
    if rows
        .iter()
        .all(|row| matches!(row, Record::Display(_) | Record::Forensic(_)))
    {
        Ok(())
    } else {
        Err(pre.refuse("a decision carries only Display or Forensic rows beside its facts"))
    }
}

/// A report is written exactly when its payer owes one.
fn owed_report(pre: &Pre<'_>, reports: bool, mail: &Mail) -> Result<(), Refusal> {
    if reports == mail.owes() {
        return Ok(());
    }
    Err(pre.refuse(if mail.owes() {
        "the owed report must be the parent's only fact, on the same line"
    } else {
        "no debt authorizes a report or another participant"
    }))
}

/// Every open agent below `root`, `root` included, has a control pre-state.
fn subtree_held(pre: &Pre<'_>, root: AgentId) -> Result<(), Refusal> {
    pre.forest
        .subtree(root)
        .into_iter()
        .try_for_each(|id| pre.state(id).map(drop))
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
pub(super) fn opens(state: &ControlState, imported: &[PostId], discarded: &[PostId]) -> bool {
    let mail = state.mail();
    mail.opening_due()
        || !imported.is_empty()
        || !discarded.is_empty()
        || mail.job().is_some()
        || mail.owes()
}

/// Accept `line` against `pre`, or refuse it. Steps the folds on copies.
pub(super) fn accept(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Stepped, Refusal> {
    if line.is_empty() {
        return Err(pre.refuse("a line must not be empty"));
    }
    let body = if let Some(decision) = Decision::of(line, pre)? {
        let written = decision.entries(pre)?;
        let written = rows(&written);
        let body = shared_encoding(pre.stamp, line.iter().copied(), written.iter().copied())
            .map_err(|error| pre.refuse(format!("the line has no encoding: {error}")))?;
        Some(body.ok_or_else(|| {
            pre.refuse(format!(
                "the line is not what its {} decision writes at this pre-state; expected [{}], found [{}]",
                decision.name(),
                shape(&written),
                shape(line),
            ))
        })?)
    } else {
        local(line, pre)?;
        None
    };
    let (states, delta) = step(line, pre)?;
    Ok(Stepped {
        states,
        delta,
        body,
    })
}

/// The agent whose transcript accepting `line` needs: that of the decision it
/// reads as, else the one agent of a local line.
pub(super) fn context_agent(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Option<AgentId>, Refusal> {
    Ok(match Decision::of(line, pre)? {
        Some(decision) => decision.context_agent(),
        None => line.first().map(|&(agent, _)| agent),
    })
}

/// `agent`'s `records` as an accepted local line, with its effect on the folds.
pub(super) fn local_line(
    agent: AgentId,
    records: NonEmpty<Record>,
    pre: &Pre<'_>,
) -> Result<(Entries, Stepped), Refusal> {
    let line = records.map(|row| (agent, row));
    let stepped = accept_local(&rows(&line), pre)?;
    Ok((line, stepped))
}

/// Accept `line` as a local line, which no decision owns: a line that
/// [`Decision::of`] reads as a decision is refused, whether or not it is whole.
fn accept_local(line: &[Row<'_>], pre: &Pre<'_>) -> Result<Stepped, Refusal> {
    if let Some(decision) = Decision::of(line, pre)? {
        return Err(pre.refuse(format!(
            "this line is a {}: write it as that decision, not as a local line of one agent",
            decision.name()
        )));
    }
    local(line, pre)?;
    let (states, delta) = step(line, pre)?;
    Ok(Stepped {
        states,
        delta,
        body: None,
    })
}

fn shape(line: &[Row<'_>]) -> String {
    line.iter()
        .map(|&(agent, row)| format!("{agent}:{}", label(row)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn label(row: &Record) -> &'static str {
    match row {
        Record::Display(_) => "Display",
        Record::Forensic(_) => "Forensic",
        Record::Transcript(transcript) => match transcript {
            Transcript::System { .. } => "Transcript::System",
            Transcript::UserPrompt { .. } => "Transcript::UserPrompt",
            Transcript::Steering { .. } => "Transcript::Steering",
            Transcript::Import { .. } => "Transcript::Import",
            Transcript::Inherited { .. } => "Transcript::Inherited",
            Transcript::AssistantMessage { .. } => "Transcript::AssistantMessage",
            Transcript::ToolDispatched { .. } => "Transcript::ToolDispatched",
            Transcript::ToolResult(_) => "Transcript::ToolResult",
            Transcript::Evicted(_) => "Transcript::Evicted",
            Transcript::Rewound { .. } => "Transcript::Rewound",
            Transcript::Cleared => "Transcript::Cleared",
        },
        Record::Control(control) => match control {
            Control::SessionStarted(_) => "Control::SessionStarted",
            Control::SessionResumed { .. } => "Control::SessionResumed",
            Control::SessionClosed => "Control::SessionClosed",
            Control::Cleared => "Control::Cleared",
            Control::Rebound => "Control::Rebound",
            Control::Dismissed { .. } => "Control::Dismissed",
            Control::Fired { .. } => "Control::Fired",
            Control::JobOpened => "Control::JobOpened",
            Control::JobSettled { .. } => "Control::JobSettled",
            Control::Status { .. } => "Control::Status",
            Control::Posted(_) => "Control::Posted",
            Control::Taken { .. } => "Control::Taken",
            Control::Withdrawn { .. } => "Control::Withdrawn",
            Control::Scheduled { .. } => "Control::Scheduled",
            Control::Unscheduled { .. } => "Control::Unscheduled",
            Control::ModelChanged { .. } => "Control::ModelChanged",
            Control::WindowNarrowed { .. } => "Control::WindowNarrowed",
        },
    }
}

/// One participant, and only rows that no decision owns.
fn local(line: &[Row<'_>], pre: &Pre<'_>) -> Result<(), Refusal> {
    if pre.number == 1 {
        return Err(pre.refuse("line 1, and only line 1, founds the run"));
    }
    let (owner, _) = line[0];
    for (index, &(agent, row)) in line.iter().enumerate() {
        let at = Seq::new(pre.number, index);
        if agent != owner {
            return Err(Refusal::at(
                at,
                format!(
                    "a line that is no decision has one participant, not agents {owner} and {agent}"
                ),
            ));
        }
        let mail = pre.states.get(&agent).map(ControlState::mail);
        local_row(row, mail).map_err(|why| Refusal::at(at, format!("agent {agent}: {why}")))?;
    }
    Ok(())
}

fn local_row(row: &Record, mail: Option<&Mail>) -> Result<(), String> {
    let owned = || {
        Err(format!(
            "{} is written only inside a decision, and no decision rebuilds this line",
            label(row)
        ))
    };
    match row {
        Record::Display(_) | Record::Forensic(_) => Ok(()),
        Record::Transcript(transcript) => {
            if matches!(
                transcript,
                Transcript::Inherited { .. } | Transcript::Cleared | Transcript::Import { .. }
            ) {
                owned()
            } else {
                Ok(())
            }
        }
        Record::Control(control) => match control {
            Control::Posted(post) => {
                if matches!(
                    post.sender,
                    Sender::Human { .. } | Sender::Command(_) | Sender::Surface
                ) {
                    Ok(())
                } else {
                    owned()
                }
            }
            Control::Withdrawn { posts } => posts.iter().try_for_each(|id| {
                match mail.and_then(|mail| mail.post(*id)) {
                    Some(Post {
                        sender: Sender::Human { .. } | Sender::Surface | Sender::Wakeup { .. },
                        ..
                    }) => Ok(()),
                    Some(_) => Err(format!(
                        "post {} is withdrawn only inside the decision of its sender; a line alone withdraws human, surface and wakeup posts",
                        id.get()
                    )),
                    None => Err(format!("post {} is not pending", id.get())),
                }
            }),
            Control::Taken { .. }
            | Control::JobOpened
            | Control::JobSettled { .. }
            | Control::Scheduled { .. }
            | Control::Unscheduled { .. }
            | Control::ModelChanged { .. }
            | Control::WindowNarrowed { .. } => Ok(()),
            Control::SessionStarted(_)
            | Control::SessionResumed { .. }
            | Control::SessionClosed
            | Control::Cleared
            | Control::Rebound
            | Control::Dismissed { .. }
            | Control::Fired { .. }
            | Control::Status { .. } => owned(),
        },
    }
}

/// Validate each agent's transcript rows and step its folds on copies.
fn step(
    line: &[Row<'_>],
    pre: &Pre<'_>,
) -> Result<(BTreeMap<AgentId, ControlState>, ForestDelta), Refusal> {
    let mut parts = BTreeMap::<AgentId, Vec<(Seq, &Record)>>::new();
    for (index, &(agent, row)) in line.iter().enumerate() {
        parts
            .entry(agent)
            .or_default()
            .push((Seq::new(pre.number, index), row));
    }
    let mut states = BTreeMap::new();
    let mut delta = ForestDelta::new();
    for (id, rows) in parts {
        let refuse = |why: &str| Refusal::at(rows[0].0, format!("agent {id}: {why}"));
        let head = if let Record::Control(Control::SessionStarted(started)) = rows[0].1 {
            Some(started)
        } else {
            None
        };
        let (mut state, mut node) = if let Some(started) = head {
            let owner = started.lineage.parent().map_or(Ok(id), |parent| {
                pre.forest
                    .get(parent)
                    .map(|node| node.root)
                    .ok_or_else(|| refuse("helper has no parent"))
            })?;
            (
                Some(ControlState::open(started)),
                Node {
                    lineage: started.lineage,
                    root: owner,
                    birth: pre.number,
                    last: pre.number,
                    epoch: pre.number,
                    end: End::Open,
                },
            )
        } else {
            validate(id, &rows, pre)?;
            let node = *pre
                .forest
                .get(id)
                .filter(|node| node.is_open())
                .ok_or_else(|| refuse("the agent is unknown or closed"))?;
            (pre.states.get(&id).cloned(), node)
        };
        let mut closed = false;
        for (index, &(seq, row)) in rows.iter().enumerate() {
            if closed {
                return Err(Refusal::at(
                    seq,
                    format!("a row follows SessionClosed for agent {id}"),
                ));
            }
            let Record::Control(control) = row else {
                continue;
            };
            if index == 0 && head.is_some() {
                continue;
            }
            state
                .as_mut()
                .ok_or_else(|| Refusal::at(seq, format!("agent {id} has no control pre-state")))?
                .step(pre.number, control)
                .map_err(|why| Refusal::at(seq, why))?;
            if matches!(
                control,
                Control::Cleared | Control::Rebound | Control::SessionClosed
            ) {
                node.epoch = pre.number;
            }
            if matches!(control, Control::SessionClosed) {
                node.end = End::Closed(pre.number);
                closed = true;
            }
        }
        node.last = pre.number;
        let _ = delta.insert(id, node);
        if let Some(state) = state {
            let _ = states.insert(id, state);
        }
    }
    Ok((states, delta))
}

fn validate(id: AgentId, rows: &[(Seq, &Record)], pre: &Pre<'_>) -> Result<(), Refusal> {
    let mut transcripts = rows
        .iter()
        .filter_map(|&(seq, row)| match row {
            Record::Transcript(value) => Some((seq, value)),
            Record::Control(_) | Record::Forensic(_) | Record::Display(_) => None,
        })
        .peekable();
    let Some(&(seq, _)) = transcripts.peek() else {
        return Ok(());
    };
    let context = pre
        .context_of(id)
        .map_err(|refusal| Refusal::at(seq, refusal.reason))?;
    context.validate_transcripts(transcripts.map(|(seq, value)| {
        Recorded::new(
            id,
            Locus {
                seq,
                bytes: 0..0,
                sum: Sum(0),
            },
            pre.stamp,
            value.clone(),
        )
    }))
}

/// `rows` as the part of a line that `agent` writes.
fn part(
    agent: AgentId,
    rows: impl IntoIterator<Item = Record>,
) -> impl Iterator<Item = (AgentId, Record)> {
    rows.into_iter().map(move |row| (agent, row))
}

fn birth(
    started: &Started,
    task: Option<Post>,
    inherited: Option<&Inherited>,
    system: &str,
) -> impl Iterator<Item = Record> {
    iter::once(Record::Control(Control::SessionStarted(started.clone())))
        .chain(task.map(|post| Record::Control(Control::Posted(post))))
        .chain(inherited.map(|inherited| {
            Transcript::Inherited {
                turns: inherited.turns.clone(),
                evictions: inherited.evictions.clone(),
            }
            .into()
        }))
        .chain([Transcript::System {
            text: system.to_owned(),
        }
        .into()])
}

/// `child`'s report to its parent, when the decision writes one.
fn reported(
    child_state: &ControlState,
    child: AgentId,
    text: Option<&str>,
) -> Option<(AgentId, Record)> {
    text.zip(child_state.mail().parent())
        .map(|(text, parent)| (parent, post(Sender::Report { child }, text.to_owned())))
}

/// Every open agent below `target`, deepest first, closes as ended.
fn close_descendants(
    pre: &Pre<'_>,
    target: AgentId,
    include_target: bool,
) -> impl Iterator<Item = (AgentId, Record)> {
    pre.forest
        .subtree(target)
        .into_iter()
        .rev()
        .filter(move |id| include_target || *id != target)
        .flat_map(|id| part(id, pre.states[&id].close_line(Cause::Ended, None)))
}

fn epoch_withdrawals(
    forest: &Forest,
    owner: AgentId,
    state: &ControlState,
    clearing: bool,
) -> Option<Control> {
    let owner_epoch = forest.get(owner).map(|node| node.epoch);
    let superseded = |mut from| {
        while let Some(node) = forest.get(from) {
            let Lineage::Helper { parent } = node.lineage else {
                return false;
            };
            if parent == owner {
                return owner_epoch.is_some_and(|epoch| node.birth > epoch);
            }
            from = parent;
        }
        false
    };
    ControlState::withdraw(state.mail().pending().filter_map(|(id, p)| {
        let discard = match p.sender {
            Sender::Report { .. } | Sender::Surface => true,
            Sender::Wakeup { .. } => clearing,
            Sender::Agent { from } => superseded(from),
            Sender::Human { .. } | Sender::Command(_) | Sender::Seed(_) => false,
        };
        discard.then_some(id)
    }))
}

fn take(id: PostId) -> Control {
    Control::Taken {
        posts: NonEmpty::one(id),
    }
}

fn post(sender: Sender, text: String) -> Record {
    Record::Control(Control::Posted(Post { sender, text }))
}
