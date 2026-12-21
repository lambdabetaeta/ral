//! Admission of a whole line; no I/O and no mutation of its pre-state.

use super::context::Context;
use super::forest::{End, ForestDelta, Node};
use super::{
    AgentId, Cause, Control, ControlState, Forest, Inherited, Life, Lineage, Locus, NonEmpty, Post,
    PostId, Record, Recorded, SeedKind, Sender, Seq, Started, Status, Sum, Transcript, Verb,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

mod lines;
pub(crate) use lines::*;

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

pub(super) struct Judgment {
    pub(super) states: BTreeMap<AgentId, ControlState>,
    pub(super) delta: ForestDelta,
}

struct Part<'a> {
    agent: AgentId,
    rows: Vec<(Seq, &'a Record)>,
    facts: Vec<&'a Record>,
}

impl Part<'_> {
    fn refuse(&self, why: impl Into<String>) -> Refusal {
        Refusal::at(
            self.rows[0].0,
            format!("agent {}: {}", self.agent, why.into()),
        )
    }

    fn has(&self, predicate: impl Fn(&Record) -> bool) -> bool {
        self.facts.iter().any(|r| predicate(r))
    }

    fn head(&self) -> Option<&Started> {
        match self.facts.first() {
            Some(Record::Control(Control::SessionStarted(started))) => Some(started),
            _ => None,
        }
    }
}

pub(super) fn judge_rows<'a>(
    number: u64,
    stamp: u64,
    rows: impl IntoIterator<Item = (AgentId, &'a Record)>,
    forest: &Forest,
    mut states: BTreeMap<AgentId, ControlState>,
    inherited_from: Option<&Context>,
    context: Option<(AgentId, &Context)>,
) -> Result<Judgment, Refusal> {
    let mut slots = BTreeMap::<AgentId, usize>::new();
    let mut parts = Vec::<Part<'_>>::new();
    for (index, (agent, row)) in (0..).zip(rows) {
        let ix = *slots.entry(agent).or_insert_with(|| {
            let ix = parts.len();
            parts.push(Part {
                agent,
                rows: Vec::new(),
                facts: Vec::new(),
            });
            ix
        });
        parts[ix].rows.push((Seq::new(number, index), row));
        if matches!(row, Record::Control(_) | Record::Transcript(_)) {
            parts[ix].facts.push(row);
        }
    }
    if parts.is_empty() {
        return Err(Refusal::at(Seq::new(number, 0), "a line must not be empty"));
    }
    let rule = Rule {
        forest,
        states: &states,
    };
    rule.shape(&parts, number, stamp, inherited_from)?;
    for part in parts.iter().filter(|part| part.head().is_none()) {
        let mut rows = part
            .rows
            .iter()
            .filter_map(|&(seq, row)| match row {
                Record::Transcript(value) => Some((seq, value)),
                Record::Control(_) | Record::Forensic(_) | Record::Display(_) => None,
            })
            .peekable();
        if let Some(&(seq, _)) = rows.peek() {
            let context = context
                .filter(|&(agent, ctx)| agent == part.agent && ctx.agent() == agent)
                .map(|(_, context)| context)
                .ok_or_else(|| {
                    Refusal::at(
                        seq,
                        format!("no transcript pre-state for agent {}", part.agent),
                    )
                })?;
            context.validate_transcripts(rows.map(|(seq, value)| {
                Recorded::new(
                    part.agent,
                    Locus {
                        seq,
                        bytes: 0..0,
                        sum: Sum(0),
                    },
                    stamp,
                    value.clone(),
                )
            }))?;
        }
    }

    let mut stepped = BTreeMap::new();
    let mut delta = ForestDelta::new();
    for part in &parts {
        let id = part.agent;
        let (mut state, mut node) = if let Some(started) = part.head() {
            let owner = started.lineage.parent().map_or(Ok(id), |parent| {
                forest
                    .get(parent)
                    .map(|n| n.root)
                    .ok_or_else(|| part.refuse("helper has no parent"))
            })?;
            (
                Some(ControlState::open(started)),
                Node {
                    lineage: started.lineage,
                    root: owner,
                    birth: number,
                    last: number,
                    epoch: number,
                    end: End::Open,
                },
            )
        } else {
            let node = *forest
                .get(id)
                .filter(|n| n.is_open())
                .ok_or_else(|| part.refuse("the agent is unknown or closed"))?;
            (states.remove(&id), node)
        };
        let mut closed = false;
        for (index, &(seq, row)) in part.rows.iter().enumerate() {
            if closed {
                return Err(Refusal::at(
                    seq,
                    format!("a row follows SessionClosed for agent {id}"),
                ));
            }
            let Record::Control(control) = row else {
                continue;
            };
            if index == 0 && part.head().is_some() {
                continue;
            }
            state
                .as_mut()
                .ok_or_else(|| Refusal::at(seq, format!("agent {id} has no control pre-state")))?
                .step(number, control)
                .map_err(|why| Refusal::at(seq, why))?;
            if matches!(
                control,
                Control::Cleared | Control::Rebound | Control::SessionClosed
            ) {
                node.epoch = number;
            }
            if matches!(control, Control::SessionClosed) {
                node.end = End::Closed(number);
                closed = true;
            }
        }
        node.last = number;
        let _ = delta.insert(id, node);
        if let Some(state) = state {
            let _ = stepped.insert(id, state);
        }
    }
    Ok(Judgment {
        states: stepped,
        delta,
    })
}

struct Rule<'a> {
    forest: &'a Forest,
    states: &'a BTreeMap<AgentId, ControlState>,
}

impl Rule<'_> {
    fn open(&self, at: &Part<'_>, id: AgentId) -> Result<&Node, Refusal> {
        self.forest
            .get(id)
            .filter(|node| node.is_open())
            .ok_or_else(|| at.refuse(format!("agent {id} is unknown or closed")))
    }

    fn state(&self, part: &Part<'_>) -> Result<&ControlState, Refusal> {
        self.states
            .get(&part.agent)
            .ok_or_else(|| part.refuse("missing control pre-state"))
    }

    fn shape(
        &self,
        parts: &[Part<'_>],
        number: u64,
        stamp: u64,
        witness: Option<&Context>,
    ) -> Result<(), Refusal> {
        let first = &parts[0];
        let head = parts
            .iter()
            .find(|p| p.has(|r| matches!(r, Record::Control(Control::SessionStarted(_)))));
        if let Some(head) = head {
            return self.birth(parts, head, number, witness);
        }
        if number == 1 || witness.is_some() {
            return Err(first.refuse(
                "line 1 must found the run; only a birth may carry an inheritance witness",
            ));
        }
        if let Some(owner) = parts.iter().find(|p| {
            p.has(|r| {
                matches!(
                    r,
                    Record::Control(
                        Control::Cleared | Control::Rebound | Control::Dismissed { .. }
                    )
                )
            })
        }) {
            return self.epoch_or_dismiss(parts, owner);
        }
        if parts.iter().any(is_close) {
            return self.close(parts);
        }
        if let Some(owner) = parts
            .iter()
            .find(|p| p.has(|r| matches!(r, Record::Control(Control::SessionResumed { .. }))))
        {
            return self.opening(parts, owner);
        }
        if let Some(owner) = parts
            .iter()
            .find(|p| p.has(|r| matches!(r, Record::Control(Control::Status { .. }))))
        {
            return self.payment(parts, owner);
        }
        if let Some(target) = parts.iter().find(|p| {
            p.has(|r| {
                matches!(
                    r,
                    Record::Control(Control::Posted(Post {
                        sender: Sender::Agent { .. },
                        ..
                    }))
                )
            })
        }) {
            let [
                Record::Control(Control::Posted(Post {
                    sender: Sender::Agent { from },
                    ..
                })),
            ] = target.facts.as_slice()
            else {
                return Err(target.refuse("a message target carries just the agent post"));
            };
            let _sender = self.open(target, *from)?;
            if target.agent == *from || !actor_rows(parts, *from) {
                return Err(
                    target.refuse("a message needs two distinct endpoints and no other facts")
                );
            }
            return Ok(());
        }
        if let Some(owner) = parts
            .iter()
            .find(|p| p.has(|r| matches!(r, Record::Control(Control::Fired { .. }))))
        {
            if parts.len() != 1 {
                return Err(owner.refuse("a fire cannot touch another agent"));
            }
            return self.fire(owner, stamp);
        }
        if parts.iter().any(|p| {
            p.has(|r| {
                matches!(
                    r,
                    Record::Control(Control::Posted(Post {
                        sender: Sender::Seed(_),
                        ..
                    }))
                )
            })
        }) {
            return self.stage(parts);
        }
        if let [one] = parts
            && one.facts.iter().all(|row| local(row))
        {
            return Ok(());
        }
        Err(first
            .refuse("the line is neither a single local decision nor a complete paired decision"))
    }

    fn birth(
        &self,
        parts: &[Part<'_>],
        child: &Part<'_>,
        number: u64,
        witness: Option<&Context>,
    ) -> Result<(), Refusal> {
        let Some(started) = child.head() else {
            return Err(child.refuse("Started must be the first fact of a birth"));
        };
        if !matches!(child.rows[0].1, Record::Control(Control::SessionStarted(_))) {
            return Err(child.refuse("Started must be the first row of its agent"));
        }
        if self.forest.get(child.agent).is_some() || child.agent.get().checked_add(1).is_none() {
            return Err(child.refuse("the birth ID is already used or exhausts the agent ID space"));
        }
        let tail = &child.facts[1..];
        let inherit = |tail: &[&Record]| -> Result<(), Refusal> {
            match (tail, witness) {
                ([Record::Transcript(Transcript::System { .. })], None) => Ok(()),
                ([Record::Transcript(Transcript::Inherited { turns, evictions }), Record::Transcript(Transcript::System { .. })], Some(actor))
                    if started.lineage.actor() == Some(actor.agent())
                        && actor.linked() == *turns
                        && actor.evictions() == *evictions => Ok(()),
                _ => Err(child.refuse("the birth must end in System, preceded only by the actor's exact inheritance when carried")),
            }
        };
        match started.lineage {
            Lineage::Found { .. } => {
                if number != 1 || child.agent.get() != 0 || parts.len() != 1 || witness.is_some() {
                    return Err(child.refuse("only agent 0 can found the run, alone on line 1"));
                }
                inherit(tail)
            }
            Lineage::Helper { parent } => {
                let _parent = self.open(child, parent)?;
                if parent >= child.agent || !actor_rows(parts, parent) {
                    return Err(child.refuse(
                        "a spawn needs an older, open actor carrying only presentation rows",
                    ));
                }
                let [
                    Record::Control(Control::Posted(Post {
                        sender: Sender::Agent { from },
                        ..
                    })),
                    rest @ ..,
                ] = tail
                else {
                    return Err(child.refuse("a spawn must post the parent's task exactly once"));
                };
                if *from != parent {
                    return Err(child.refuse("the birth task must be posted by the parent"));
                }
                inherit(rest)
            }
            Lineage::New { actor } | Lineage::Branch { actor } => {
                let _actor = self.open(child, actor)?;
                let [a, b] = parts else {
                    return Err(
                        child.refuse("a hatch needs the actor's command take before the birth")
                    );
                };
                let branch = matches!(started.lineage, Lineage::Branch { .. });
                if a.agent != actor
                    || b.agent != child.agent
                    || actor >= child.agent
                    || branch != witness.is_some()
                {
                    return Err(child.refuse(
                        "a branch must inherit from its older actor, and /new must not inherit",
                    ));
                }
                let [taken] = a.facts.as_slice() else {
                    return Err(a.refuse("a hatch takes just one command"));
                };
                let command = self.command(a, taken)?;
                let ((true, Verb::Branch { name }) | (false, Verb::New { name })) =
                    (branch, command)
                else {
                    return Err(a.refuse("the taken command does not name this hatch decision"));
                };
                if name.as_ref().is_some_and(|n| *n != started.name) {
                    return Err(child.refuse("the hatch name differs from the requested name"));
                }
                inherit(tail)
            }
        }
    }

    fn command<'a>(&'a self, at: &Part<'_>, row: &Record) -> Result<&'a Verb, Refusal> {
        if let Some(id) = single_take(row)
            && let Some(Post {
                sender: Sender::Command(verb),
                ..
            }) = self.state(at)?.mail().post(id)
        {
            return Ok(verb);
        }
        Err(at.refuse("expected a take of one pending command"))
    }

    fn payment(&self, parts: &[Part<'_>], owner: &Part<'_>) -> Result<(), Refusal> {
        let state = self.state(owner)?;
        let Some(Record::Control(Control::Status { .. })) = owner.facts.first() else {
            return Err(owner.refuse("a payment starts with its status"));
        };
        if let Some(parent) = state.mail().parent() {
            exact(owner, &owner.facts[1..], payment_tail(state))?;
            report(parts, 0, parent, owner, state.mail().owes())
        } else if parts.len() == 1 && owner.facts.len() == 1 && state.mail().answering() {
            Ok(())
        } else {
            Err(owner.refuse("a root may reply only to a taken, unanswered seed, without a report"))
        }
    }

    fn close(&self, parts: &[Part<'_>]) -> Result<(), Refusal> {
        let (index, target) = parts
            .iter()
            .enumerate()
            .rfind(|(_, p)| is_close(p))
            .expect("a close has a closing participant");
        self.closures(&parts[..=index], target, target.agent, true, true)?;
        let mail = self.state(target)?.mail();
        match mail.parent() {
            Some(parent) => report(parts, index, parent, target, mail.owes()),
            None if index + 1 == parts.len() => Ok(()),
            None => Err(target.refuse("a root close cannot report to another agent")),
        }
    }

    fn closures(
        &self,
        closing: &[Part<'_>],
        at: &Part<'_>,
        target: AgentId,
        include_target: bool,
        self_close: bool,
    ) -> Result<(), Refusal> {
        let expected: BTreeSet<_> = self
            .forest
            .subtree(target)
            .into_iter()
            .filter(|id| include_target || *id != target)
            .collect();
        let actual: BTreeSet<_> = closing.iter().map(|p| p.agent).collect();
        if actual != expected {
            return Err(at.refuse(format!(
                "the close set is {actual:?}, expected the open subtree {expected:?}"
            )));
        }
        let mut seen = BTreeSet::new();
        for part in closing.iter().rev() {
            let node = self.open(part, part.agent)?;
            if let Some(parent) = node.lineage.parent()
                && actual.contains(&parent)
                && !seen.contains(&parent)
            {
                return Err(part.refuse("a descendant must close before its ancestor"));
            }
            let _ = seen.insert(part.agent);
            let terminal = self_close && part.agent == target;
            let taken = part.facts.first().and_then(|r| single_take(r));
            if let Some(taken) = taken
                && (!terminal
                    || !matches!(
                        self.state(part)?.mail().post(taken),
                        Some(Post {
                            sender: Sender::Command(Verb::Close),
                            ..
                        })
                    ))
            {
                return Err(part.refuse("only a self-close may take its pending /close"));
            }
            let why = if terminal {
                part.facts
                    .iter()
                    .find_map(|r| {
                        let Record::Control(Control::Status {
                            status: Status::Failed(why),
                        }) = r
                        else {
                            return None;
                        };
                        Some(why.clone())
                    })
                    .unwrap_or(Cause::Ended)
            } else {
                Cause::Ended
            };
            exact(part, &part.facts, self.state(part)?.close_line(why, taken))?;
        }
        Ok(())
    }

    fn epoch_or_dismiss(&self, parts: &[Part<'_>], owner: &Part<'_>) -> Result<(), Refusal> {
        let Some((last, before)) = parts.split_last() else {
            unreachable!()
        };
        if last.agent != owner.agent {
            return Err(owner.refuse("the owner follows its closing descendants"));
        }
        let state = self.state(owner)?;
        match owner.facts.as_slice() {
            [Record::Control(Control::Dismissed { helper })] => {
                let child = self.open(owner, *helper)?;
                let actor = self.open(owner, owner.agent)?;
                if child.lineage.parent() != Some(owner.agent) || child.birth <= actor.epoch {
                    return Err(
                        owner.refuse("dismissal needs an open direct helper in the current epoch")
                    );
                }
                self.closures(before, owner, *helper, true, false)
            }
            [taken, .., Record::Transcript(Transcript::Cleared)] => {
                if !matches!(self.command(owner, taken)?, Verb::Clear) {
                    return Err(owner.refuse("a clear must take its pending /clear"));
                }
                self.closures(before, owner, owner.agent, false, false)?;
                let taken = single_take(taken).expect("the clear takes its command");
                exact(
                    owner,
                    &owner.facts,
                    clear_owner(self.forest, owner.agent, state, taken),
                )
            }
            [
                Record::Control(Control::Rebound),
                ..,
                Record::Transcript(Transcript::System { text }),
            ] => {
                if state.mail().parent().is_some() {
                    return Err(owner.refuse("only a human root can rebind"));
                }
                self.closures(before, owner, owner.agent, false, false)?;
                exact(
                    owner,
                    &owner.facts,
                    rebind_owner(self.forest, owner.agent, state, text.clone()),
                )
            }
            _ => Err(owner.refuse("expected exactly one dismissal, clear, or rebind")),
        }
    }

    fn fire(&self, owner: &Part<'_>, stamp: u64) -> Result<(), Refusal> {
        let [
            post @ ..,
            Record::Control(Control::Fired {
                label,
                booking,
                next_unix_ms,
            }),
        ] = owner.facts.as_slice()
        else {
            return Err(owner.refuse("a fire must end in Fired"));
        };
        let state = self.state(owner)?;
        if state.schedules().booked(label) != Some(*booking)
            || next_unix_ms.is_some_and(|t| t <= stamp)
        {
            return Err(owner.refuse(
                "a fire requires a current booking and any successor must be after the line's time",
            ));
        }
        let pending = state
            .mail()
            .pending()
            .any(|(_, p)| p.sender == Sender::Wakeup { booking: *booking });
        match (pending, post) {
            (true, []) => Ok(()),
            (
                false,
                [
                    Record::Control(Control::Posted(Post {
                        sender: Sender::Wakeup { booking: posted },
                        ..
                    })),
                ],
            ) if posted == booking => Ok(()),
            _ => Err(owner.refuse(
                "a fire posts exactly one wakeup unless that booking already has one pending",
            )),
        }
    }

    fn stage(&self, parts: &[Part<'_>]) -> Result<(), Refusal> {
        for part in parts {
            let node = self.open(part, part.agent)?;
            if node.lineage.parent().is_some()
                || !matches!(
                    part.facts.as_slice(),
                    [Record::Control(Control::Posted(Post {
                        sender: Sender::Seed(_),
                        ..
                    }))]
                )
            {
                return Err(part.refuse(
                    "a stage posts one seed to each participating human root and nothing else",
                ));
            }
        }
        Ok(())
    }

    fn opening(&self, parts: &[Part<'_>], owner: &Part<'_>) -> Result<(), Refusal> {
        let state = self.state(owner)?;
        let mail = state.mail();
        let expected = usize::from(mail.job().is_some()) + usize::from(mail.owes());
        let Some((
            prefix,
            [
                Record::Control(Control::SessionResumed {
                    imported,
                    interrupted,
                }),
                tail @ ..,
            ],
        )) = owner.facts.split_at_checked(expected)
        else {
            return Err(
                owner.refuse("an opening must settle its job and debt, then resume and import")
            );
        };
        exact(
            owner,
            prefix,
            state
                .stopped_job()
                .into_iter()
                .chain(mail.owes().then_some(Control::Status {
                    status: Status::Failed(Cause::Restarted),
                }))
                .map(Record::Control),
        )?;
        let (discarded, message) = match tail {
            [Record::Transcript(Transcript::Import { message, .. })] => (None, message),
            [
                Record::Control(Control::Withdrawn { posts }),
                Record::Transcript(Transcript::Import { message, .. }),
            ] => (Some(posts), message),
            _ => {
                return Err(
                    owner.refuse("an opening must import exactly one turn after withdrawals")
                );
            }
        };
        let discarded: Vec<_> = discarded.into_iter().flatten().copied().collect();
        let mut reserved = None;
        let mut should_interrupt = matches!(mail.life(), Life::Working(_) | Life::Interrupted);
        let mut expected_imports = Vec::new();
        let mut expected_discards = Vec::new();
        for (id, post) in mail.pending() {
            if matches!(post.sender, Sender::Seed(_))
                && !imported.contains(&id)
                && !discarded.contains(&id)
                && reserved.is_none()
            {
                reserved = Some(id);
                continue;
            }
            match &post.sender {
                Sender::Human { .. }
                | Sender::Agent { .. }
                | Sender::Report { .. }
                | Sender::Seed(SeedKind::Prompt) => {
                    should_interrupt = true;
                    expected_imports.push(id);
                }
                Sender::Wakeup { .. } => expected_imports.push(id),
                Sender::Command(_) | Sender::Surface | Sender::Seed(SeedKind::Continue) => {
                    expected_discards.push(id);
                }
            }
        }
        if *interrupted != should_interrupt
            || imported != &expected_imports
            || discarded != expected_discards
            || message.role != genai::chat::ChatRole::User
            || (!mail.opening_due()
                && prefix.is_empty()
                && imported.is_empty()
                && discarded.is_empty())
        {
            return Err(owner.refuse("an opening must resolve its pending mail in ID order and preserve the interruption it found"));
        }
        match mail.parent() {
            Some(parent) => report(parts, 0, parent, owner, mail.owes()),
            None if parts.len() == 1 => Ok(()),
            None => Err(owner.refuse("a human root's opening cannot post a report")),
        }
    }
}

fn actor_rows(parts: &[Part<'_>], actor: AgentId) -> bool {
    match parts {
        [_] => true,
        [a, _] => a.agent == actor && a.facts.is_empty(),
        _ => false,
    }
}

fn is_close(part: &Part<'_>) -> bool {
    part.has(|row| matches!(row, Record::Control(Control::SessionClosed)))
}

fn single_take(row: &Record) -> Option<PostId> {
    let Record::Control(Control::Taken { posts }) = row else {
        return None;
    };
    posts.rest.is_empty().then_some(posts.first)
}

fn report(
    parts: &[Part<'_>],
    index: usize,
    parent: AgentId,
    child: &Part<'_>,
    owed: bool,
) -> Result<(), Refusal> {
    if parts[index].agent == child.agent {
        match (owed, &parts[index + 1..]) {
            (false, []) => return Ok(()),
            (true, [side])
                if side.agent == parent
                    && matches!(side.facts.as_slice(), [Record::Control(Control::Posted(Post { sender: Sender::Report { child: from }, .. }))] if *from == child.agent) =>
            {
                return Ok(());
            }
            _ => {}
        }
    }
    Err(child.refuse(if owed {
        "the owed report must be the parent's only fact, on the same line"
    } else {
        "no debt authorizes a report or another participant"
    }))
}

fn local(row: &Record) -> bool {
    match row {
        Record::Control(control) => match control {
            Control::Posted(post) => matches!(
                post.sender,
                Sender::Human { .. } | Sender::Command(_) | Sender::Surface
            ),
            Control::Taken { .. }
            | Control::Withdrawn { .. }
            | Control::JobOpened
            | Control::JobSettled { .. }
            | Control::Scheduled { .. }
            | Control::Unscheduled { .. }
            | Control::ModelChanged { .. }
            | Control::WindowNarrowed { .. } => true,
            Control::SessionStarted(_)
            | Control::SessionResumed { .. }
            | Control::SessionClosed
            | Control::Cleared
            | Control::Rebound
            | Control::Dismissed { .. }
            | Control::Fired { .. }
            | Control::Status { .. } => false,
        },
        Record::Transcript(transcript) => !matches!(
            transcript,
            Transcript::Inherited { .. } | Transcript::Cleared
        ),
        Record::Display(_) | Record::Forensic(_) => true,
    }
}

fn exact(
    part: &Part<'_>,
    actual: &[&Record],
    expected: impl IntoIterator<Item = Record>,
) -> Result<(), Refusal> {
    let mut expected = expected.into_iter();
    if actual
        .iter()
        .all(|a| expected.next().is_some_and(|b| same(a, &b)))
        && expected.next().is_none()
    {
        Ok(())
    } else {
        Err(part.refuse("the line does not resolve exactly its pre-state obligations in order"))
    }
}

fn same(a: &Record, b: &Record) -> bool {
    match (a, b) {
        (
            Record::Control(Control::Taken { posts: a }),
            Record::Control(Control::Taken { posts: b }),
        )
        | (
            Record::Control(Control::Withdrawn { posts: a }),
            Record::Control(Control::Withdrawn { posts: b }),
        ) => a == b,
        (
            Record::Control(Control::JobSettled { job: a, stopped: x }),
            Record::Control(Control::JobSettled { job: b, stopped: y }),
        ) => a == b && x == y,
        (
            Record::Control(Control::Status { status: a }),
            Record::Control(Control::Status { status: b }),
        ) => a == b,
        (
            Record::Control(Control::Unscheduled { label: a }),
            Record::Control(Control::Unscheduled { label: b }),
        )
        | (
            Record::Transcript(Transcript::System { text: a }),
            Record::Transcript(Transcript::System { text: b }),
        ) => a == b,
        (Record::Control(Control::SessionClosed), Record::Control(Control::SessionClosed))
        | (Record::Control(Control::Cleared), Record::Control(Control::Cleared))
        | (Record::Control(Control::Rebound), Record::Control(Control::Rebound))
        | (Record::Transcript(Transcript::Cleared), Record::Transcript(Transcript::Cleared)) => {
            true
        }
        _ => false,
    }
}
