//! [`OfferedItems`]: items the mailbox offers its owner, borrowed exclusively until taken or returned.

use super::super::emitter::rows_of;
use super::super::live_agent::{InHand, LiveAgent};
use super::super::post::Source;
use super::super::run::Guard;
use super::next::held;
use super::queue::waiting;
use super::{AgentAddress, AgentMailbox, PostDetail};
use crate::provider::{ModelSelection, Pick};
use crate::record::context::Context;
use crate::record::{
    AgentCommand, AgentId, Authored, Commit, LocalControl, Mail, NonEmpty, Post, PostId, Sender,
    Unavailable, Verb, grouped,
};
use std::collections::VecDeque;

pub(crate) enum OfferedItem {
    /// A run of human posts, or one other post.
    Input {
        posts: NonEmpty<(PostId, Post)>,
        extra: Option<PostDetail>,
    },
    Command(PostId, AgentCommand),
    Model(PostId, Pick),
    /// A helper's thread has ended: join it.
    Join(AgentId),
}

/// Items offered to the owner, borrowed exclusively from the mailbox.
pub(crate) struct OfferedItems<'a> {
    pub(super) mailbox: &'a mut AgentMailbox,
    pub(super) units: VecDeque<OfferedItem>,
}

pub(crate) enum FollowUp {
    Nothing,
    /// `JobOpened` iff no job is open.
    Job,
    Model(ModelSelection),
}

impl LiveAgent {
    /// Group waiting posts into one item to offer.
    pub(super) fn unit(&self, run: NonEmpty<(PostId, &Post)>) -> OfferedItem {
        let head = run.first.0;
        match (&run.first.1.sender, self.extras.get(&head)) {
            (Sender::Command(Verb::Other(command)), _) => {
                OfferedItem::Command(head, command.clone())
            }
            (_, Some(PostDetail::Model(pick))) => OfferedItem::Model(head, pick.clone()),
            (_, extra) => OfferedItem::Input {
                posts: run.map(|(id, post)| (id, post.clone())),
                extra: extra.cloned(),
            },
        }
    }
}

impl Guard<'_> {
    /// Every waiting item up to the first rewrite, which only `next` offers.
    pub(super) fn offer_prefix(&mut self, owner: AgentId) -> VecDeque<OfferedItem> {
        let (Some(live), Some(control)) = (self.live_agents.get(&owner), self.log.control(owner))
        else {
            return VecDeque::new();
        };
        if live.exchange_cancelled() {
            return VecDeque::new();
        }
        let posts = waiting(control.mail(), live)
            .take_while(|(_, post)| Source::of(&post.sender) != Source::ContextRewrite)
            .filter(|(_, post)| !held(live, post));
        let offered: Vec<_> = grouped(posts).map(|run| live.unit(run)).collect();
        let mut units: VecDeque<_> = live.joins.iter().copied().map(OfferedItem::Join).collect();
        if !offered.is_empty()
            && let Some(live) = self.live_agents.get_mut(&owner)
        {
            live.offered_posts
                .extend(offered.iter().flat_map(OfferedItem::posts));
        }
        units.extend(offered);
        units
    }

    /// Return the items and clear `offered_posts`.
    fn restore(&mut self, owner: AgentId, units: &mut VecDeque<OfferedItem>) {
        units.clear();
        let (Some(live), Some(control)) = (self.live_agents.get(&owner), self.log.control(owner))
        else {
            return;
        };
        let exchanging = matches!(live.in_hand, Some(InHand::Exchange(_)));
        let over = exchanging && control.mail().job().is_none();
        // Writing nothing wakes nobody.
        if live.offered_posts.is_empty() && !over {
            return;
        }
        let live = self.live_agents.get_mut(&owner).expect("read above");
        live.offered_posts.clear();
        if over {
            live.in_hand = None;
        }
    }
}

impl OfferedItem {
    /// The posts a unit holds.
    pub(super) fn posts(&self) -> impl Iterator<Item = PostId> {
        let (inputs, command) = match self {
            Self::Input { posts, .. } => (Some(posts), None),
            Self::Command(id, _) | Self::Model(id, _) => (None, Some(*id)),
            Self::Join(_) => (None, None),
        };
        inputs
            .into_iter()
            .flat_map(|posts| posts.iter().map(|&(id, _)| id))
            .chain(command)
    }

    /// The unit's posts while they are still pending.
    fn pending_posts(&self, mail: &Mail) -> Option<NonEmpty<PostId>> {
        NonEmpty::collect(self.posts()).filter(|posts| mail.post(posts.first).is_some())
    }
}

impl OfferedItems<'_> {
    pub(crate) fn address(&self) -> &AgentAddress {
        self.mailbox.address()
    }

    pub(crate) fn front(&self) -> Option<&OfferedItem> {
        self.units.front()
    }

    /// Commit the front post or human run and what it becomes, folding `tail`
    /// into `context` where one is given.
    pub(crate) fn take(
        &mut self,
        follow_up: FollowUp,
        tail: Vec<Authored>,
        context: Option<&mut Context>,
    ) -> Result<Option<(Commit, OfferedItem)>, Unavailable> {
        self.decide(|units, guard, owner| {
            let Some(unit) = units.front() else {
                return Ok(None);
            };
            let mail = guard.log.control(owner).expect("a live owner").mail();
            let Some(posts) = unit.pending_posts(mail) else {
                drop(units.pop_front());
                return Ok(None);
            };
            let taken = LocalControl::Taken { posts };
            let opens = matches!(follow_up, FollowUp::Job) && mail.job().is_none();
            let line = match follow_up {
                FollowUp::Job if opens => NonEmpty {
                    first: LocalControl::JobOpened,
                    rest: vec![taken],
                },
                FollowUp::Model(selected) => NonEmpty {
                    first: taken,
                    rest: vec![LocalControl::ModelChanged { selected }],
                },
                FollowUp::Nothing | FollowUp::Job => NonEmpty::one(taken),
            };
            let commit = guard.local(owner, rows_of(line, tail), context, None)?;
            if opens && let Some(live) = guard.live_agents.get_mut(&owner) {
                // A stop was of the job before.
                live.stopped = false;
            }
            Ok(units.pop_front().map(|unit| (commit, unit)))
        })
    }

    /// Give the front command's post to `act` and remove the command if it succeeds.
    pub(crate) fn take_by<T, E>(
        &mut self,
        act: impl FnOnce(&AgentMailbox, PostId) -> Result<T, E>,
    ) -> Result<T, E> {
        let Some(&OfferedItem::Command(post, _)) = self.units.front() else {
            unreachable!("only a command is taken by a decision of its own");
        };
        let taken = act(self.mailbox, post)?;
        drop(self.units.pop_front());
        Ok(taken)
    }

    /// Take every offered input as steering, in one line; `prepare` runs unlocked.
    pub(crate) fn take_steering(
        &mut self,
        context: &mut Context,
        prepare: impl FnMut(&OfferedItem) -> Vec<Authored>,
    ) -> Result<Option<Commit>, Unavailable> {
        let prepared: Vec<_> = self
            .units
            .iter()
            .take_while(|unit| matches!(unit, OfferedItem::Input { .. }))
            .map(prepare)
            .collect();
        self.decide(|units, guard, owner| {
            let mail = guard.log.control(owner).expect("a live owner").mail();
            let count = prepared.len();
            let mut posts = Vec::new();
            let mut tail = Vec::new();
            for (unit, records) in units.iter().zip(prepared) {
                if let Some(unit_posts) = unit.pending_posts(mail) {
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

    /// Pop the front `Join` and remove it from the agent's live state.
    pub(crate) fn join(&mut self) -> Result<Option<AgentId>, Unavailable> {
        self.decide(|units, guard, owner| {
            let Some(&OfferedItem::Join(id)) = units.front() else {
                return Ok(None);
            };
            let live = guard
                .live_agents
                .get_mut(&owner)
                .expect("a live owner has live state");
            let index = live.joins.iter().position(|&join| join == id);
            let _ = live
                .joins
                .remove(index.expect("an offered join stays in the live state"));
            drop(units.pop_front());
            Ok(Some(id))
        })
    }

    /// Run `decide` under the lock, unless the owner has ended or its exchange
    /// is cancelled, which gives everything back.
    fn decide<T>(
        &mut self,
        decide: impl FnOnce(
            &mut VecDeque<OfferedItem>,
            &mut Guard<'_>,
            AgentId,
        ) -> Result<Option<T>, Unavailable>,
    ) -> Result<Option<T>, Unavailable> {
        let address = self.mailbox.address();
        let owner = address.id();
        let mut guard = address.run().lock()?;
        let decided = if guard
            .living(owner)?
            .is_some_and(|live| !live.exchange_cancelled())
        {
            decide(&mut self.units, &mut guard, owner)
        } else {
            guard.restore(owner, &mut self.units);
            Ok(None)
        };
        drop(guard);
        decided
    }
}

impl Drop for OfferedItems<'_> {
    fn drop(&mut self) {
        let address = self.mailbox.address();
        if let Ok(mut guard) = address.run().lock() {
            guard.restore(address.id(), &mut self.units);
        }
    }
}
