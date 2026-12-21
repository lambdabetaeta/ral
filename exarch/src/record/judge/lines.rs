//! Decision constructors derive their obligations from the current folds.

use super::super::SeedKind;
use super::{
    AgentId, Cause, Control, ControlState, Forest, Inherited, Lineage, NonEmpty, Post, PostId,
    Record, Sender, Started, Status, Transcript,
};
use ral_core::data::FOValue;

pub(crate) type DecisionLine = NonEmpty<(AgentId, NonEmpty<Record>)>;

pub(crate) fn found(started: Started, system: String) -> DecisionLine {
    NonEmpty::one((AgentId::new(0), birth(started, None, None, system)))
}

pub(crate) fn spawn(
    actor: AgentId,
    child: AgentId,
    started: Started,
    task: String,
    inherited: Option<&Inherited>,
    system: String,
    rows: Vec<Record>,
) -> DecisionLine {
    let task = Post {
        sender: Sender::Agent { from: actor },
        text: task,
    };
    before(
        NonEmpty::collect(rows).map(|rows| (actor, rows)),
        (child, birth(started, Some(task), inherited, system)),
    )
}

pub(crate) fn hatch(
    actor: AgentId,
    child: AgentId,
    started: Started,
    command: PostId,
    inherited: Option<&Inherited>,
    system: String,
    rows: Vec<Record>,
) -> DecisionLine {
    NonEmpty {
        first: (
            actor,
            NonEmpty {
                first: Record::Control(take(command)),
                rest: rows,
            },
        ),
        rest: vec![(child, birth(started, None, inherited, system))],
    }
}

fn birth(
    started: Started,
    task: Option<Post>,
    inherited: Option<&Inherited>,
    system: String,
) -> NonEmpty<Record> {
    NonEmpty {
        first: Record::Control(Control::SessionStarted(started)),
        rest: task
            .map(|p| Record::Control(Control::Posted(p)))
            .into_iter()
            .chain(inherited.map(|i| {
                Transcript::Inherited {
                    turns: i.turns.clone(),
                    evictions: i.evictions.clone(),
                }
                .into()
            }))
            .chain([Transcript::System { text: system }.into()])
            .collect(),
    }
}

pub(crate) fn message(
    actor: AgentId,
    target: AgentId,
    text: String,
    rows: Vec<Record>,
) -> DecisionLine {
    before(
        NonEmpty::collect(rows).map(|rows| (actor, rows)),
        (target, post(Sender::Agent { from: actor }, text)),
    )
}

pub(crate) fn payment(
    agent: AgentId,
    state: &ControlState,
    status: Status<FOValue>,
    report: String,
) -> DecisionLine {
    let parent = state.mail().parent();
    NonEmpty {
        first: (
            agent,
            NonEmpty {
                first: Record::Control(Control::Status { status }),
                rest: if parent.is_some() {
                    payment_tail(state).collect()
                } else {
                    Vec::new()
                },
            },
        ),
        rest: report_part(agent, state, report).into_iter().collect(),
    }
}

pub(super) fn payment_tail(state: &ControlState) -> impl Iterator<Item = Record> {
    state
        .unschedule_all()
        .chain(ControlState::withdraw(state.mail().pending().filter_map(
            |(id, p)| matches!(p.sender, Sender::Wakeup { .. }).then_some(id),
        )))
        .map(Record::Control)
}

pub(in crate::record) fn report_part(
    agent: AgentId,
    state: &ControlState,
    text: String,
) -> Option<(AgentId, NonEmpty<Record>)> {
    state
        .mail()
        .parent()
        .filter(|_| state.mail().owes())
        .map(|parent| (parent, post(Sender::Report { child: agent }, text)))
}

pub(crate) fn self_close<'a>(
    forest: &Forest,
    state: impl Fn(AgentId) -> &'a ControlState,
    target: AgentId,
    why: Cause,
    taken: Option<PostId>,
    report: String,
) -> DecisionLine {
    let owner = state(target);
    let mut line = before(
        close_descendants(forest, &state, target, false),
        (target, owner.close_line(why, taken)),
    );
    line.rest.extend(report_part(target, owner, report));
    line
}

pub(crate) fn dismiss<'a>(
    forest: &Forest,
    state: impl Fn(AgentId) -> &'a ControlState,
    actor: AgentId,
    helper: AgentId,
    rows: Vec<Record>,
) -> DecisionLine {
    before(
        close_descendants(forest, state, helper, true),
        (
            actor,
            NonEmpty {
                first: Record::Control(Control::Dismissed { helper }),
                rest: rows,
            },
        ),
    )
}

pub(crate) fn clear<'a>(
    forest: &Forest,
    state: impl Fn(AgentId) -> &'a ControlState,
    owner: AgentId,
    taken: PostId,
) -> DecisionLine {
    before(
        close_descendants(forest, &state, owner, false),
        (owner, clear_owner(forest, owner, state(owner), taken)),
    )
}

pub(crate) fn rebind<'a>(
    forest: &Forest,
    state: impl Fn(AgentId) -> &'a ControlState,
    owner: AgentId,
    system: String,
) -> DecisionLine {
    before(
        close_descendants(forest, &state, owner, false),
        (owner, rebind_owner(forest, owner, state(owner), system)),
    )
}

fn close_descendants<'a>(
    forest: &Forest,
    state: impl Fn(AgentId) -> &'a ControlState,
    target: AgentId,
    include_target: bool,
) -> impl Iterator<Item = (AgentId, NonEmpty<Record>)> {
    forest
        .subtree(target)
        .into_iter()
        .rev()
        .filter(move |id| include_target || *id != target)
        .map(move |id| (id, state(id).close_line(Cause::Ended, None)))
}

pub(super) fn clear_owner(
    forest: &Forest,
    owner: AgentId,
    state: &ControlState,
    taken: PostId,
) -> NonEmpty<Record> {
    NonEmpty {
        first: Record::Control(take(taken)),
        rest: state
            .stopped_job()
            .into_iter()
            .chain([Control::Cleared])
            .chain(epoch_withdrawals(forest, owner, state, true))
            .chain(state.unschedule_all())
            .map(Record::Control)
            .chain([Transcript::Cleared.into()])
            .collect(),
    }
}

pub(super) fn rebind_owner(
    forest: &Forest,
    owner: AgentId,
    state: &ControlState,
    system: String,
) -> NonEmpty<Record> {
    NonEmpty {
        first: Record::Control(Control::Rebound),
        rest: epoch_withdrawals(forest, owner, state, false)
            .map(Record::Control)
            .into_iter()
            .chain([Transcript::System { text: system }.into()])
            .collect(),
    }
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

pub(crate) fn fire(
    agent: AgentId,
    state: &ControlState,
    label: &str,
    next_unix_ms: Option<u64>,
    text: String,
) -> Option<DecisionLine> {
    let booking = state.schedules().booked(label)?;
    let fired = Record::Control(Control::Fired {
        label: label.into(),
        booking,
        next_unix_ms,
    });
    let pending = state
        .mail()
        .pending()
        .any(|(_, p)| p.sender == Sender::Wakeup { booking });
    let rows = if pending {
        NonEmpty::one(fired)
    } else {
        NonEmpty {
            first: post(Sender::Wakeup { booking }, text).first,
            rest: vec![fired],
        }
    };
    Some(NonEmpty::one((agent, rows)))
}

pub(crate) fn stage(seeds: NonEmpty<(AgentId, SeedKind, String)>) -> DecisionLine {
    let part = |(agent, kind, text)| (agent, post(Sender::Seed(kind), text));
    NonEmpty {
        first: part(seeds.first),
        rest: seeds.rest.into_iter().map(part).collect(),
    }
}

fn take(id: PostId) -> Control {
    Control::Taken {
        posts: NonEmpty::one(id),
    }
}

fn post(sender: Sender, text: String) -> NonEmpty<Record> {
    NonEmpty::one(Record::Control(Control::Posted(Post { sender, text })))
}

fn before<T>(items: impl IntoIterator<Item = T>, last: T) -> NonEmpty<T> {
    let mut items = items.into_iter();
    match items.next() {
        Some(first) => NonEmpty {
            first,
            rest: items.chain([last]).collect(),
        },
        None => NonEmpty::one(last),
    }
}
