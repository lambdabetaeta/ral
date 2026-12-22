//! The builders of a decision, which hold the run's policy: what each chooses,
//! beside what it copies from the state before it. [`Line::apply`] does not
//! re-make a choice, so changing one leaves older logs readable.
//!
//! [`Line::apply`]: super::Line::apply

use super::{Decision, Pre, Refusal};
use crate::record::{
    AgentId, Cause, ControlState, Life, Mail, PostId, Presentation, SeedKind, Sender, Status,
};
use genai::chat::ChatMessage;
use ral_core::data::FOValue;

impl Pre<'_> {
    /// A payment by `agent`; `report` is what a parent owed a reply is told.
    ///
    /// # Errors
    /// The agent is closed, or a report is given and it has no parent.
    pub(crate) fn pay(
        &self,
        agent: AgentId,
        status: Status<FOValue>,
        report: Option<String>,
    ) -> Result<Decision, Refusal> {
        let report = self.addressed(agent, report)?;
        Ok(Decision::Pay {
            agent,
            status,
            report,
        })
    }

    /// The close of `target` and all below it, failing it with `cause` if it owes a reply.
    ///
    /// # Errors
    /// The agent is closed, or a report is given and it has no parent.
    pub(crate) fn close(
        &self,
        target: AgentId,
        taken: Option<PostId>,
        cause: Cause,
        report: Option<String>,
    ) -> Result<Decision, Refusal> {
        let parent = self.node(target)?.lineage.parent();
        let mail = self.state(target)?.mail();
        Ok(Decision::Close {
            target,
            closed: self.below(target),
            taken,
            withdrawn: withdrawn_at_close(mail, taken),
            failed: mail.owes(parent).then_some(cause),
            report: self.addressed(target, report)?,
        })
    }

    /// # Errors
    /// The actor or helper is closed.
    pub(crate) fn dismiss(
        &self,
        actor: AgentId,
        helper: AgentId,
        rows: Vec<Presentation>,
    ) -> Result<Decision, Refusal> {
        let _ = self.node(actor)?;
        let _ = self.node(helper)?;
        Ok(Decision::Dismiss {
            actor,
            helper,
            closed: self.below(helper),
            rows,
        })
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

    /// A fire of `label`'s current booking, posting `text` unless a wakeup is pending.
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

    /// The opening of a reopened `agent`, leaving `reserved` pending.
    ///
    /// # Errors
    /// The agent is closed, its context is not given, or a report is given and
    /// it has no parent.
    pub(crate) fn open(
        &self,
        agent: AgentId,
        reserved: Option<PostId>,
        note: ChatMessage,
        rows: Vec<Presentation>,
        report: Option<String>,
    ) -> Result<Decision, Refusal> {
        let (interrupted, imported, discarded) = opening_mail(self.state(agent)?, reserved);
        Ok(Decision::Open {
            agent,
            turn: self.context_of(agent)?.next_id(),
            interrupted,
            imported,
            discarded,
            reserved,
            note,
            rows,
            report: self.addressed(agent, report)?,
        })
    }

    /// `text` addressed to `agent`'s parent.
    fn addressed(
        &self,
        agent: AgentId,
        text: Option<String>,
    ) -> Result<Option<(AgentId, String)>, Refusal> {
        let parent = self.node(agent)?.lineage.parent();
        text.map(|text| {
            parent
                .map(|parent| (parent, text))
                .ok_or_else(|| self.refuse(format!("agent {agent} has no parent to report to")))
        })
        .transpose()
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
                Sender::Wakeup { .. } => clearing,
                Sender::Agent { from } => below(from),
                Sender::Human { .. } | Sender::Command(_) | Sender::Seed(_) => false,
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

/// What a pending post becomes when its agent reopens: interrupted, imported, discarded.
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
pub(in crate::record) fn opens(
    state: &ControlState,
    parent: Option<AgentId>,
    imported: &[PostId],
    discarded: &[PostId],
) -> bool {
    let mail = state.mail();
    mail.opening_due() || !imported.is_empty() || !discarded.is_empty() || mail.owes(parent)
}
