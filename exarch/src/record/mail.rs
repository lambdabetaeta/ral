//! Pending input and its reply obligations.

use super::{AgentId, Cause, JobId, Life, LocalControl, NonEmpty, Post, PostId, Sender, Status};
use ral_core::data::FOValue;
use std::collections::BTreeMap;

/// One agent's mail. Its owner's parent, which decides what it owes, is the
/// forest's to say.
#[derive(Clone, Debug, PartialEq)]
pub struct Mail {
    life: Life,
    pending: BTreeMap<PostId, Post>,
    answering: bool,
    status: Option<(u64, Status<FOValue>)>,
    named: u64,
    opening_due: bool,
}

impl Mail {
    pub(super) fn new() -> Self {
        Self {
            life: Life::Idle,
            pending: BTreeMap::new(),
            answering: false,
            status: None,
            named: 0,
            opening_due: true,
        }
    }

    pub fn life(&self) -> Life {
        self.life
    }

    pub fn pending(&self) -> impl Iterator<Item = (PostId, &Post)> {
        self.pending.iter().map(|(&id, post)| (id, post))
    }

    pub fn post(&self, id: PostId) -> Option<&Post> {
        self.pending.get(&id)
    }

    /// Whether `post` comes from `parent`, and so is owed a reply.
    pub fn by_parent(parent: Option<AgentId>, post: &Post) -> bool {
        matches!(post.sender, Sender::Agent { from } if Some(from) == parent)
    }

    /// Whether this agent, a helper of `parent`, owes it a reply.
    pub fn owes(&self, parent: Option<AgentId>) -> bool {
        parent.is_some()
            && (self.answering || self.pending.values().any(|p| Self::by_parent(parent, p)))
    }

    pub fn answering(&self) -> bool {
        self.answering
    }

    pub fn status(&self) -> Option<&(u64, Status<FOValue>)> {
        self.status.as_ref()
    }

    pub fn job(&self) -> Option<JobId> {
        match self.life {
            Life::Working(job) => Some(job),
            Life::Idle | Life::Interrupted => None,
        }
    }

    pub fn opening_due(&self) -> bool {
        self.opening_due
    }

    pub(super) fn step_local(
        &mut self,
        line: u64,
        parent: Option<AgentId>,
        control: &LocalControl,
    ) -> Result<(), String> {
        match control {
            LocalControl::JobOpened => {
                if !matches!(self.life, Life::Idle | Life::Interrupted) {
                    return Err("JobOpened needs an idle or interrupted session".into());
                }
                self.name(line)?;
                self.life = Life::Working(JobId::from(line));
                self.opening_due = true;
            }
            LocalControl::JobSettled { job, .. } => {
                if self.job() != Some(*job) {
                    return Err(format!(
                        "JobSettled names {job:?}, but the open job is {:?}",
                        self.job()
                    ));
                }
                self.life = Life::Idle;
            }
            LocalControl::Posted(post) => self.enqueue(line, post.clone().into())?,
            LocalControl::Taken { posts } => {
                posts.iter().try_for_each(|&id| self.take_one(id, parent))?;
            }
            LocalControl::Withdrawn { posts } => {
                for &id in posts {
                    match self.pending.get(&id).map(|post| &post.sender) {
                        Some(Sender::Human { .. } | Sender::Surface | Sender::Wakeup { .. }) => {}
                        Some(_) => {
                            return Err(format!(
                                "post {} is withdrawn only inside the decision of its sender; a line alone withdraws human, surface and wakeup posts",
                                id.get()
                            ));
                        }
                        None => return Err(format!("post {} is not pending", id.get())),
                    }
                    let _ = self.withdraw_one(id)?;
                }
            }
            LocalControl::Scheduled { .. }
            | LocalControl::Unscheduled { .. }
            | LocalControl::ModelChanged { .. }
            | LocalControl::Pinned { .. }
            | LocalControl::Briefed { .. }
            | LocalControl::WindowNarrowed { .. }
            | LocalControl::EngineMade(_)
            | LocalControl::Asked { .. } => {}
        }
        Ok(())
    }

    /// `line` names the post.
    pub(super) fn enqueue(&mut self, line: u64, post: Post) -> Result<(), String> {
        self.name(line)?;
        drop(self.pending.insert(PostId(line), post));
        Ok(())
    }

    /// Take a pending post as input; a parent's request or a root's seed is then answering.
    pub(super) fn take_one(&mut self, id: PostId, parent: Option<AgentId>) -> Result<(), String> {
        let post = self.withdraw_one(id)?;
        self.answering |= Self::by_parent(parent, &post)
            || (parent.is_none() && matches!(post.sender, Sender::Seed(_)));
        Ok(())
    }

    /// Record `status` as the answer. A helper's pending wakeups die with its debt.
    pub(super) fn pay(&mut self, line: u64, parent: Option<AgentId>, status: Status<FOValue>) {
        self.answer(line, status);
        if parent.is_some() {
            self.pending
                .retain(|_, post| !matches!(post.sender, Sender::Wakeup { .. }));
        }
    }

    /// Close: nothing stays in hand or pending, and a `cause` fails what was owed.
    pub(super) fn close(&mut self, line: u64, cause: Option<Cause>) {
        if let Some(cause) = cause {
            self.answer(line, Status::Failed(cause));
        }
        self.life = Life::Idle;
        self.answering = false;
        self.pending.clear();
    }

    /// Start afresh, taking the `/clear` `command`.
    pub(super) fn clear_epoch(
        &mut self,
        command: PostId,
        withdrawn: &[PostId],
    ) -> Result<(), String> {
        let _ = self.withdraw_one(command)?;
        self.withdraw(withdrawn)?;
        self.answering = false;
        self.life = Life::Idle;
        self.opening_due = true;
        Ok(())
    }

    pub(super) fn withdraw(&mut self, posts: &[PostId]) -> Result<(), String> {
        posts
            .iter()
            .try_for_each(|&id| self.withdraw_one(id).map(drop))
    }

    /// Reopen after a restart, which fails a helper's owed reply.
    pub(super) fn reopen(
        &mut self,
        line: u64,
        parent: Option<AgentId>,
        interrupted: bool,
        imported: &[PostId],
        discarded: &[PostId],
    ) -> Result<(), String> {
        if self.owes(parent) {
            self.answer(line, Status::Failed(Cause::Restarted));
        }
        self.withdraw(imported)?;
        self.withdraw(discarded)?;
        self.answering = false;
        self.life = if interrupted {
            Life::Interrupted
        } else {
            Life::Idle
        };
        self.opening_due = false;
        Ok(())
    }

    fn answer(&mut self, line: u64, status: Status<FOValue>) {
        self.status = Some((line, status));
        self.answering = false;
    }

    fn name(&mut self, line: u64) -> Result<(), String> {
        if line <= self.named {
            return Err("a line names at most one new post or job per agent".into());
        }
        self.named = line;
        Ok(())
    }

    fn withdraw_one(&mut self, id: PostId) -> Result<Post, String> {
        self.pending
            .remove(&id)
            .ok_or_else(|| format!("post {id:?} is not pending"))
    }
}

/// The posts as items: a human run, which a preface opens, is one.
pub(crate) fn grouped<'a>(
    posts: impl Iterator<Item = (PostId, &'a Post)>,
) -> impl Iterator<Item = NonEmpty<(PostId, &'a Post)>> {
    let mut posts = posts.peekable();
    std::iter::from_fn(move || {
        let first = posts.next()?;
        let mut rest = Vec::new();
        if matches!(first.1.sender, Sender::Human { .. }) {
            rest.extend(std::iter::from_fn(|| {
                posts.next_if(|(_, post)| matches!(post.sender, Sender::Human { preface: None }))
            }));
        }
        Some(NonEmpty { first, rest })
    })
}

/// The text of a run, as the agent reads it.
pub(crate) fn joined<'a>(run: impl Iterator<Item = &'a Post>) -> String {
    run.map(|post| post.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a person reads of `posts`: the human runs, and with `commands` the commands.
pub(crate) fn listed<'a>(
    posts: impl Iterator<Item = (PostId, &'a Post)>,
    commands: bool,
) -> Vec<String> {
    grouped(posts)
        .filter_map(|run| match run.first.1.sender {
            Sender::Human { .. } => Some(joined(run.iter().map(|&(_, post)| post))),
            Sender::Command(_) if commands => Some(run.first.1.text.clone()),
            Sender::Command(_)
            | Sender::Agent { .. }
            | Sender::Report { .. }
            | Sender::Surface
            | Sender::Wakeup { .. }
            | Sender::Seed(_) => None,
        })
        .collect()
}
