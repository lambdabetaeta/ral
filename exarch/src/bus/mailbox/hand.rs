//! Lending: items taken off a desk, exclusively borrowed from the mailbox until
//! they are taken or given back.

use super::super::desk::{Desk, Queued};
use super::super::run::Guard;
use super::super::seam::rows_of;
use super::queue::{Group, grouped, waiting};
use super::{AgentAddress, AgentMailbox, Command, Input};
use crate::provider::Selected;
use crate::record::context::Context;
use crate::record::{AgentId, Authored, Commit, LocalControl, Mail, NonEmpty, PostId, Unavailable};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

pub(crate) enum Unit {
    /// A run of human posts under its head's preface, or one other input, as posted.
    Input(NonEmpty<(PostId, Input)>),
    Command(PostId, Command),
    /// A helper's thread has ended: join it.
    Join(AgentId),
}

/// Lent items, exclusively borrowed from the mailbox.
pub(crate) struct Hand<'a> {
    pub(super) mailbox: &'a mut AgentMailbox,
    pub(super) units: VecDeque<Unit>,
}

pub(crate) enum Then {
    Nothing,
    /// `JobOpened` iff no job is open.
    Job,
    Model(Selected),
}

impl Desk {
    /// Move a group of waiting posts' payloads into a unit.
    pub(super) fn lend(&mut self, group: Group<PostId>) -> Unit {
        let mut take = |post| {
            let payload = self.payloads.remove(&post);
            (post, payload.expect("a waiting post has its payload"))
        };
        match group {
            Group::Run(run) => Unit::Input(run.map(|post| match take(post) {
                (id, Queued::Input(input)) => (id, input),
                (_, Queued::Command(_)) => unreachable!("a human run contains only inputs"),
            })),
            Group::One(post) => match take(post) {
                (id, Queued::Input(input)) => Unit::Input(NonEmpty::one((id, input))),
                (id, Queued::Command(command)) => Unit::Command(id, command),
            },
        }
    }
}

impl Guard<'_> {
    /// Every waiting item up to the first rewrite, which only `next` lends.
    pub(super) fn lend_prefix(&mut self, owner: AgentId) -> VecDeque<Unit> {
        let (Some(desk), Some(control)) = (self.desks.get(&owner), self.log.control(owner)) else {
            return VecDeque::new();
        };
        if desk.exchange_cancelled() {
            return VecDeque::new();
        }
        let posts = waiting(control.mail(), desk).take_while(|(id, _)| {
            !matches!(desk.payloads[id], Queued::Command(Command::Rewrite(_)))
        });
        let groups: Vec<_> = grouped(posts).map(Group::ids).collect();
        let joins: Vec<_> = desk.joins.iter().copied().map(Unit::Join).collect();
        if groups.is_empty() {
            return joins.into();
        }
        let desk = self.desks.get_mut(&owner).expect("read above");
        joins
            .into_iter()
            .chain(groups.into_iter().map(|group| desk.lend(group)))
            .collect()
    }

    /// Give back the payloads of the lent posts still pending.
    fn restore(&mut self, owner: AgentId, units: &mut VecDeque<Unit>) {
        let (Some(desk), Some(control)) = (self.desks.get(&owner), self.log.control(owner)) else {
            units.clear();
            return;
        };
        let mail = control.mail();
        let lent: BTreeMap<_, _> = units
            .drain(..)
            .flat_map(|unit| match unit {
                Unit::Input(inputs) => inputs
                    .into_iter()
                    .map(|(id, input)| (id, Queued::Input(input)))
                    .collect(),
                Unit::Command(id, command) => vec![(id, Queued::Command(command))],
                Unit::Join(_) => Vec::new(),
            })
            .filter(|&(id, _)| mail.post(id).is_some())
            .collect();
        let over = desk.exchange.is_some() && mail.job().is_none();
        // Writing nothing wakes nobody.
        if lent.is_empty() && !over {
            return;
        }
        let desk = self.desks.get_mut(&owner).expect("read above");
        desk.payloads.extend(lent);
        if over {
            desk.exchange = None;
        }
    }
}

impl Unit {
    /// A lent unit's posts, which leave the mail together; none once it no longer holds them.
    fn lent_posts(&self, mail: &Mail) -> Option<NonEmpty<PostId>> {
        let posts = match self {
            Self::Input(inputs) => NonEmpty {
                first: inputs.first.0,
                rest: inputs.rest.iter().map(|(id, _)| *id).collect(),
            },
            Self::Command(id, _) => NonEmpty::one(*id),
            Self::Join(_) => return None,
        };
        mail.post(posts.first).is_some().then_some(posts)
    }
}

impl Hand<'_> {
    pub(crate) fn address(&self) -> &AgentAddress {
        self.mailbox.address()
    }

    pub(crate) fn front(&self) -> Option<&Unit> {
        self.units.front()
    }

    /// Commit the front post or human run and what it becomes.
    pub(crate) fn take(
        &mut self,
        then: Then,
        tail: Vec<Authored>,
    ) -> Result<Option<(Commit, Unit)>, Unavailable> {
        self.take_prepared(then, tail, None)
    }

    pub(crate) fn take_with_context(
        &mut self,
        context: &mut Context,
        then: Then,
        tail: Vec<Authored>,
    ) -> Result<Option<(Commit, Unit)>, Unavailable> {
        self.take_prepared(then, tail, Some(context))
    }

    fn take_prepared(
        &mut self,
        then: Then,
        tail: Vec<Authored>,
        context: Option<&mut Context>,
    ) -> Result<Option<(Commit, Unit)>, Unavailable> {
        self.decide(|units, guard, owner| {
            let Some(unit) = units.front() else {
                return Ok(None);
            };
            let mail = guard.log.control(owner).expect("a live owner").mail();
            let Some(posts) = unit.lent_posts(mail) else {
                drop(units.pop_front());
                return Ok(None);
            };
            let taken = LocalControl::Taken { posts };
            let job = matches!(then, Then::Job);
            let opens = job && mail.job().is_none();
            let line = match then {
                Then::Job if opens => NonEmpty {
                    first: LocalControl::JobOpened,
                    rest: vec![taken],
                },
                Then::Model(selected) => NonEmpty {
                    first: taken,
                    rest: vec![LocalControl::ModelChanged { selected }],
                },
                Then::Nothing | Then::Job => NonEmpty::one(taken),
            };
            let commit = guard.local(owner, rows_of(line, tail), context, None)?;
            if let Some(desk) = guard.desks.get_mut(&owner) {
                if opens {
                    desk.stopped = false;
                    desk.released = false;
                }
                if job {
                    desk.last_exchange = Some(Instant::now());
                }
            }
            Ok(units.pop_front().map(|unit| (commit, unit)))
        })
    }

    /// Take every lent input as steering, in one line; `prepare` runs unlocked.
    pub(crate) fn take_steering(
        &mut self,
        context: &mut Context,
        prepare: impl FnMut(&Unit) -> Vec<Authored>,
    ) -> Result<Option<Commit>, Unavailable> {
        let prepared: Vec<_> = self
            .units
            .iter()
            .take_while(|unit| matches!(unit, Unit::Input(_)))
            .map(prepare)
            .collect();
        self.decide(|units, guard, owner| {
            let mail = guard.log.control(owner).expect("a live owner").mail();
            let count = prepared.len();
            let mut posts = Vec::new();
            let mut tail = Vec::new();
            for (unit, records) in units.iter().zip(prepared) {
                if let Some(unit_posts) = unit.lent_posts(mail) {
                    posts.extend(unit_posts);
                    tail.extend(records);
                }
            }
            let commit = NonEmpty::collect(posts)
                .map(|posts| {
                    let line = NonEmpty::one(LocalControl::Taken { posts });
                    guard.local(owner, rows_of(line, tail), Some(context), None)
                })
                .transpose()?;
            drop(units.drain(..count));
            Ok(commit)
        })
    }

    /// Pops a front `Join` and removes it from the desk.
    pub(crate) fn join(&mut self) -> Result<Option<AgentId>, Unavailable> {
        self.decide(|units, guard, owner| {
            let Some(&Unit::Join(id)) = units.front() else {
                return Ok(None);
            };
            let desk = guard
                .desks
                .get_mut(&owner)
                .expect("a live owner has its desk");
            let index = desk.joins.iter().position(|&join| join == id);
            let _ = desk
                .joins
                .remove(index.expect("a lent join stays on the desk"));
            drop(units.pop_front());
            Ok(Some(id))
        })
    }

    /// Run `decide` under the lock, unless the owner has ended or its exchange
    /// is cancelled, which gives everything back.
    fn decide<T>(
        &mut self,
        decide: impl FnOnce(
            &mut VecDeque<Unit>,
            &mut Guard<'_>,
            AgentId,
        ) -> Result<Option<T>, Unavailable>,
    ) -> Result<Option<T>, Unavailable> {
        let address = self.mailbox.address().clone();
        address.0.journal.check_available()?;
        let owner = address.id();
        let mut guard = address.run().lock()?;
        let decided = match guard.owner(owner, address.scope_node()) {
            Ok(desk) if !desk.exchange_cancelled() => decide(&mut self.units, &mut guard, owner),
            Ok(_) | Err(_) => {
                guard.restore(owner, &mut self.units);
                Ok(None)
            }
        };
        drop(guard);
        decided
    }
}

impl Drop for Hand<'_> {
    fn drop(&mut self) {
        let address = self.mailbox.address().clone();
        if let Ok(mut guard) = address.run().lock() {
            guard.restore(address.id(), &mut self.units);
        }
    }
}
