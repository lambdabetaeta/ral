//! Lending: items taken off a desk, exclusively borrowed from the mailbox until
//! they are taken or given back.

use super::super::desk::Desk;
use super::super::post::Source;
use super::super::run::Guard;
use super::super::seam::rows_of;
use super::queue::{grouped, waiting};
use super::{AgentAddress, AgentMailbox, Command, Extra};
use crate::provider::Selected;
use crate::record::context::Context;
use crate::record::{
    AgentId, Authored, Commit, LocalControl, Mail, NonEmpty, Post, PostId, Unavailable,
};
use std::collections::VecDeque;
use std::time::Instant;

pub(crate) enum Unit {
    /// A run of human posts under its head's preface, or one other post.
    Input {
        posts: NonEmpty<(PostId, Post)>,
        extra: Option<Extra>,
    },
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
    /// What a run of waiting posts is lent as.
    pub(super) fn unit(&self, run: NonEmpty<(PostId, &Post)>) -> Unit {
        let head = run.first.0;
        match self.extras.get(&head) {
            Some(Extra::Command(command)) => Unit::Command(head, command.clone()),
            extra => Unit::Input {
                posts: run.map(|(id, post)| (id, post.clone())),
                extra: extra.cloned(),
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
        let posts = waiting(control.mail(), desk)
            .take_while(|(_, post)| Source::of(&post.sender) != Source::Rewrite);
        let lent: Vec<_> = grouped(posts).map(|run| desk.unit(run)).collect();
        let mut units: VecDeque<_> = desk.joins.iter().copied().map(Unit::Join).collect();
        if !lent.is_empty()
            && let Some(desk) = self.desks.get_mut(&owner)
        {
            desk.lent.extend(lent.iter().flat_map(Unit::posts));
        }
        units.extend(lent);
        units
    }

    /// Unmark the lent posts still pending.
    fn restore(&mut self, owner: AgentId, units: &mut VecDeque<Unit>) {
        let (Some(desk), Some(control)) = (self.desks.get(&owner), self.log.control(owner)) else {
            units.clear();
            return;
        };
        let given: Vec<_> = units
            .iter()
            .flat_map(Unit::posts)
            .filter(|post| desk.lent.contains(post))
            .collect();
        units.clear();
        let over = desk.exchange.is_some() && control.mail().job().is_none();
        // Writing nothing wakes nobody.
        if given.is_empty() && !over {
            return;
        }
        let desk = self.desks.get_mut(&owner).expect("read above");
        for post in &given {
            let _ = desk.lent.remove(post);
        }
        if over {
            desk.exchange = None;
        }
    }
}

impl Unit {
    /// The posts a unit holds.
    pub(super) fn posts(&self) -> impl Iterator<Item = PostId> {
        let (inputs, command) = match self {
            Self::Input { posts, .. } => (Some(posts), None),
            Self::Command(id, _) => (None, Some(*id)),
            Self::Join(_) => (None, None),
        };
        inputs
            .into_iter()
            .flat_map(|posts| posts.iter().map(|&(id, _)| id))
            .chain(command)
    }

    /// A lent unit's posts, which leave the mail together; none once it no longer holds them.
    fn lent_posts(&self, mail: &Mail) -> Option<NonEmpty<PostId>> {
        NonEmpty::collect(self.posts()).filter(|posts| mail.post(posts.first).is_some())
    }
}

impl Hand<'_> {
    pub(crate) fn address(&self) -> &AgentAddress {
        self.mailbox.address()
    }

    pub(crate) fn front(&self) -> Option<&Unit> {
        self.units.front()
    }

    /// Commit the front post or human run and what it becomes, folding `tail`
    /// into `context` where one is given.
    pub(crate) fn take(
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

    /// Commit a decision which itself takes the front command's post, given to
    /// `act`: the command leaves the hand with it.
    pub(crate) fn take_by<T, E>(
        &mut self,
        act: impl FnOnce(&AgentAddress, PostId) -> Result<T, E>,
    ) -> Result<T, E> {
        let Some(&Unit::Command(post, _)) = self.units.front() else {
            unreachable!("only a command is taken by a decision of its own");
        };
        let taken = act(self.mailbox.address(), post)?;
        drop(self.units.pop_front());
        Ok(taken)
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
            .take_while(|unit| matches!(unit, Unit::Input { .. }))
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
