//! Pending input and its reply obligations.

use super::{AgentId, Control, JobId, Life, Lineage, Post, PostId, Sender, Status};
use ral_core::data::FOValue;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Mail {
    parent: Option<AgentId>,
    life: Life,
    pending: BTreeMap<PostId, Post>,
    answering: bool,
    status: Option<(u64, Status<FOValue>)>,
    epoch: Option<u64>,
    named: u64,
    opening_due: bool,
}

impl Mail {
    pub(super) fn new(lineage: Lineage) -> Self {
        Self {
            parent: match lineage {
                Lineage::Helper { parent } => Some(parent),
                Lineage::Found { .. } | Lineage::New { .. } | Lineage::Branch { .. } => None,
            },
            life: Life::Idle,
            pending: BTreeMap::new(),
            answering: false,
            status: None,
            epoch: None,
            named: 0,
            opening_due: true,
        }
    }

    pub fn parent(&self) -> Option<AgentId> {
        self.parent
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

    pub fn by_parent(&self, post: &Post) -> bool {
        matches!(post.sender, Sender::Agent { from } if Some(from) == self.parent)
    }

    pub fn owes(&self) -> bool {
        self.parent.is_some()
            && (self.answering || self.pending.values().any(|p| self.by_parent(p)))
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
            Life::Idle | Life::Interrupted | Life::Closed => None,
        }
    }

    pub fn epoch(&self) -> Option<u64> {
        self.epoch
    }

    pub fn opening_due(&self) -> bool {
        self.opening_due
    }

    pub(super) fn step(&mut self, line: u64, control: &Control) -> Result<(), String> {
        if self.life == Life::Closed {
            return Err("the session is closed".into());
        }
        match control {
            Control::SessionResumed {
                interrupted,
                imported,
            } => {
                self.rest("SessionResumed")?;
                self.remove(imported, false)?;
                self.answering = false;
                self.life = if *interrupted {
                    Life::Interrupted
                } else {
                    Life::Idle
                };
                self.opening_due = false;
            }
            Control::JobOpened => {
                if !matches!(self.life, Life::Idle | Life::Interrupted) {
                    return Err("JobOpened needs an idle or interrupted session".into());
                }
                self.name(line)?;
                self.life = Life::Working(JobId::from(line));
                self.opening_due = true;
            }
            Control::JobSettled { job, .. } => {
                if self.job() != Some(*job) {
                    return Err(format!(
                        "JobSettled names {job:?}, but the open job is {:?}",
                        self.job()
                    ));
                }
                self.life = Life::Idle;
            }
            Control::Status { status } => {
                self.status = Some((line, status.clone()));
                self.answering = false;
            }
            Control::Posted(post) => {
                self.name(line)?;
                drop(self.pending.insert(PostId(line), post.clone()));
            }
            Control::Taken { posts } => self.remove(posts, true)?,
            Control::Withdrawn { posts } => self.remove(posts, false)?,
            Control::Cleared => {
                self.rest("Cleared")?;
                self.answering = false;
                self.life = Life::Idle;
                self.opening_due = true;
                self.epoch = Some(line);
            }
            Control::Rebound => self.epoch = Some(line),
            Control::SessionClosed => {
                if self.job().is_some() || self.owes() || !self.pending.is_empty() {
                    return Err(
                        "SessionClosed requires no open job, reply debt or pending input".into(),
                    );
                }
                self.life = Life::Closed;
                self.epoch = Some(line);
            }
            Control::SessionStarted(_)
            | Control::Dismissed { .. }
            | Control::Fired { .. }
            | Control::Scheduled { .. }
            | Control::Unscheduled { .. }
            | Control::ModelChanged { .. }
            | Control::WindowNarrowed { .. } => {}
        }
        Ok(())
    }

    fn name(&mut self, line: u64) -> Result<(), String> {
        if line <= self.named {
            return Err("a line names at most one new post or job per agent".into());
        }
        self.named = line;
        Ok(())
    }

    fn rest(&self, action: &str) -> Result<(), String> {
        if self.job().is_some() || (self.parent.is_some() && self.answering) {
            return Err(format!(
                "{action} requires no open job or taken parent debt"
            ));
        }
        Ok(())
    }

    fn remove<'a>(
        &mut self,
        posts: impl IntoIterator<Item = &'a PostId>,
        taken: bool,
    ) -> Result<(), String> {
        for id in posts {
            let post = self
                .pending
                .remove(id)
                .ok_or_else(|| format!("post {id:?} is not pending"))?;
            self.answering |= taken
                && (self.by_parent(&post)
                    || (self.parent.is_none() && matches!(post.sender, Sender::Seed(_))));
        }
        Ok(())
    }
}
