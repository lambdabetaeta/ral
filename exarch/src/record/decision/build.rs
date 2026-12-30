//! The builders of a decision, which hold the run's policy: what each chooses,
//! beside what it copies from the state before it. [`Line::apply`] does not
//! re-make a choice, so changing one leaves older logs readable.
//!
//! [`Line::apply`]: super::Line::apply

use super::{Decision, PreState, Refusal};
use crate::record::context::Context;
use crate::record::{
    AgentId, Cause, ControlState, JobId, Life, Mail, PostId, SeedKind, Sender, SideRow, Status,
};
use ral_core::data::FOValue;

impl PreState<'_> {
    /// A payment by `agent`; `report` is what a parent owed a reply is told.
    ///
    /// # Errors
    /// The agent is closed.
    pub(crate) fn pay(
        &self,
        agent: AgentId,
        status: Status<FOValue>,
        report: String,
        settles: Option<(JobId, bool)>,
        rows: Vec<SideRow>,
    ) -> Result<Decision, Refusal> {
        Ok(Decision::Pay {
            agent,
            settles,
            rows,
            status,
            report: self.owed(agent, report)?,
        })
    }

    #[cfg(test)]
    pub(crate) fn pay_stopped(&self, agent: AgentId) -> Result<Decision, Refusal> {
        self.pay(agent, Status::Stopped, "done".into(), None, Vec::new())
    }

    /// The close of `target` and all below it. A reply it owes fails with `cause`,
    /// and `report` tells its parent.
    ///
    /// # Errors
    /// The agent is closed.
    pub(crate) fn close(
        &self,
        target: AgentId,
        taken: Option<PostId>,
        cause: Cause,
        report: String,
    ) -> Result<Decision, Refusal> {
        let report = self.owed(target, report)?.map(|told| (cause, told));
        Ok(Decision::Close {
            target,
            closed: self.below(target),
            taken,
            withdrawn: withdrawn_at_close(self.state(target)?.mail(), taken),
            report,
        })
    }

    pub(crate) fn dismiss(&self, actor: AgentId, helper: AgentId, rows: Vec<SideRow>) -> Decision {
        Decision::Dismiss {
            actor,
            helper,
            closed: self.below(helper),
            rows,
        }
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

    /// A fire of `label`'s current booking, posting any `text` unless a wakeup is pending.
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

    /// The opening of the reopened agent whose transcript is `history`, leaving
    /// `reserved` pending.
    ///
    /// # Errors
    /// The agent is closed.
    pub(crate) fn open(
        &self,
        history: &Context,
        reserved: Option<PostId>,
        note: String,
        received: String,
        rows: Vec<SideRow>,
        report: String,
    ) -> Result<Decision, Refusal> {
        let agent = history.agent();
        let (interrupted, imported, discarded) = opening_mail(self.state(agent)?, reserved);
        let mail = self.state(agent)?.mail();
        let pictures = (imported.iter().filter_map(|&id| mail.post(id)))
            .flat_map(|post| post.pictures.iter().cloned())
            .collect();
        Ok(Decision::Open {
            agent,
            turn: history.next_id(),
            interrupted,
            imported,
            discarded,
            reserved,
            note,
            received,
            pictures,
            rows,
            report: self.owed(agent, report)?,
        })
    }

    /// `text` addressed to `agent`'s parent, if `agent` owes it a reply.
    fn owed(&self, agent: AgentId, text: String) -> Result<Option<(AgentId, String)>, Refusal> {
        let parent = self.node(agent)?.lineage.parent();
        let mail = self.state(agent)?.mail();
        Ok(parent
            .filter(|_| mail.owes(parent))
            .map(|parent| (parent, text)))
    }

    /// The pending posts a clear, or else a rebind, of `owner` withdraws: what
    /// the epoch it ends can no longer answer.
    fn superseded(&self, owner: AgentId, clearing: bool) -> Result<Vec<PostId>, Refusal> {
        let below = |mut from| {
            while let Some(parent) = self.forest.get(from).and_then(|node| node.lineage.parent()) {
                if parent == owner {
                    return true;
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
                Sender::Wakeup { .. } | Sender::Answer { .. } => clearing,
                Sender::Agent { from } => below(from),
                Sender::Human | Sender::Server | Sender::Command(_) | Sender::Seed(_) => false,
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

/// Classify pending posts on reopen: interrupted, imported, or discarded.
pub(in crate::record) fn opening_mail(
    state: &ControlState,
    reserved: Option<PostId>,
) -> (bool, Vec<PostId>, Vec<PostId>) {
    let mail = state.mail();
    let mut interrupted = matches!(mail.life(), Life::Working(_) | Life::Interrupted);
    let mut imported = Vec::new();
    let mut discarded = Vec::new();
    for (id, post) in mail.pending().filter(|(id, _)| Some(*id) != reserved) {
        match &post.sender {
            Sender::Human
            | Sender::Agent { .. }
            | Sender::Report { .. }
            | Sender::Answer { .. }
            | Sender::Seed(SeedKind::Prompt) => {
                interrupted = true;
                imported.push(id);
            }
            Sender::Wakeup { .. } => imported.push(id),
            // The caller reserves it: it is still to be read.
            Sender::Server => {}
            Sender::Command(_) | Sender::Surface | Sender::Seed(SeedKind::Continue) => {
                discarded.push(id);
            }
        }
    }
    (interrupted, imported, discarded)
}

/// Whether an opening has anything to settle, resolve or announce.
pub(in crate::record) fn opens(
    state: &ControlState,
    parent: Option<AgentId>,
    imported: &[PostId],
    discarded: &[PostId],
) -> bool {
    let mail = state.mail();
    mail.opening_due() || !imported.is_empty() || !discarded.is_empty() || mail.owes(parent)
}
