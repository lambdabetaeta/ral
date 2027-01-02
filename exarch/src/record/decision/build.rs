//! The builders of a decision, which hold the exarchate's policy: what each chooses,
//! beside what it copies from the state before it. [`Line::apply`] does not
//! re-make a choice, so changing one leaves older logs readable.
//!
//! [`Line::apply`]: super::Line::apply

use super::{Decision, Dismisser, PreState, Refusal};
use crate::record::context::Context;
use crate::record::posting::{Posting, notice_text};
use crate::record::recover::timestamp;
use crate::record::{
    AgentId, Cause, ControlState, JobId, Life, PostId, PostingId, SeedKind, Sender, SideRow,
    Status, wakeup_text,
};
use crate::schedule::Cron;
use ral_core::data::FOValue;

/// How late a fire may be before its wakeup says that it was missed.
const LATE_MS: u64 = 60_000;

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
        posting: Option<PostingId>,
    ) -> Result<Decision, Refusal> {
        Ok(Decision::Pay {
            agent,
            settles,
            rows,
            report: self.owed(agent, matches!(status, Status::Replied(_)), report)?,
            status,
            posting,
        })
    }

    #[cfg(test)]
    pub(crate) fn pay_stopped(&self, agent: AgentId) -> Result<Decision, Refusal> {
        self.pay(
            agent,
            Status::Stopped,
            "done".into(),
            None,
            Vec::new(),
            None,
        )
    }

    /// The close of `target` and all below it. A reply it owes fails with `cause`,
    /// and `report` tells its parent.
    ///
    /// # Errors
    /// The agent is closed.
    pub(crate) fn close(
        &self,
        target: AgentId,
        cause: Cause,
        report: String,
    ) -> Result<Decision, Refusal> {
        let report = self.owed(target, false, report)?.map(|told| (cause, told));
        Ok(Decision::Close {
            target,
            closed: self.below(target),
            report,
        })
    }

    /// The dismissal of `target` and all below it. `report` tells a parent that is owed a reply,
    /// unless it is the one that dismisses.
    ///
    /// # Errors
    /// The agent is closed.
    pub(crate) fn dismiss(
        &self,
        by: Dismisser,
        target: AgentId,
        report: String,
    ) -> Result<Decision, Refusal> {
        let report = match by {
            Dismisser::Person { .. } => self.owed(target, false, report)?,
            Dismisser::Agent { .. } => None,
        };
        Ok(Decision::Dismiss {
            by,
            target,
            below: self.below(target),
            report,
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

    /// A fire of `label`'s current booking, which posts its wakeup unless one is pending; a cron
    /// recurs after this line's time, and a late one says when it was due.
    ///
    /// # Errors
    /// The agent holds no booking under `label`.
    pub(crate) fn fire(&self, agent: AgentId, label: &str) -> Result<Decision, Refusal> {
        let (state, booking, schedule) = self.booking(agent, label)?;
        let text = if self.stamp.saturating_sub(schedule.next_unix_ms) > LATE_MS {
            let at = format!("missed at {}", timestamp(schedule.next_unix_ms));
            wakeup_text(label, at, &schedule.prompt)
        } else {
            wakeup_text(label, &schedule.trigger, &schedule.prompt)
        };
        let next = |cron: &Cron| cron.next_unix_ms(self.stamp);
        Ok(Decision::Fire {
            agent,
            label: label.into(),
            booking,
            next_unix_ms: schedule.cron.as_ref().and_then(next),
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
            report: self.owed(agent, false, report)?,
        })
    }

    /// `text` addressed to the parent that hears of `agent`'s end.
    fn owed(
        &self,
        agent: AgentId,
        replied: bool,
        text: String,
    ) -> Result<Option<(AgentId, String)>, Refusal> {
        Ok(self.hearer(agent, replied)?.map(|parent| (parent, text)))
    }

    /// The line that tells of `posting`: whom it tags hear it, those that are open and `live`,
    /// but no ancestor of the author that began afresh after the author was born, and nobody whom
    /// the author may not wake.
    pub(crate) fn post(
        &self,
        posting: &Posting,
        rows: Vec<SideRow>,
        live: impl Fn(AgentId) -> bool,
    ) -> Decision {
        let author = posting.author;
        let born = self.forest.get(author).map_or(0, |node| node.birth);
        let hears = |&to: &AgentId| {
            to != author
                && self.forest.get(to).is_some_and(|node| {
                    node.is_open() && (node.epoch <= born || !self.is_below(author, to))
                })
                && self.may_wake(author, to)
                && live(to)
        };
        Decision::Post {
            posting: posting.id,
            from: author,
            audience: posting.audience,
            to: posting.mentions.values().copied().filter(hears).collect(),
            text: notice_text(posting),
            rows,
        }
    }

    /// Whether `from` descends from `above`.
    fn is_below(&self, from: AgentId, above: AgentId) -> bool {
        std::iter::successors(Some(from), |&id| self.forest.get(id)?.lineage.parent())
            .skip(1)
            .any(|id| id == above)
    }

    /// The pending posts a clear, or else a rebind, of `owner` withdraws: what
    /// the epoch it ends can no longer answer.
    fn superseded(&self, owner: AgentId, clearing: bool) -> Result<Vec<PostId>, Refusal> {
        Ok(self
            .state(owner)?
            .mail()
            .pending()
            .filter(|(_, post)| match post.sender {
                Sender::Report { .. } => true,
                Sender::Surface | Sender::Wakeup { .. } | Sender::Answer { .. } => clearing,
                Sender::Agent { from, .. } => self.is_below(from, owner),
                Sender::Human | Sender::Server | Sender::Command(_) | Sender::Seed(_) => false,
            })
            .map(|(id, _)| id)
            .collect())
    }
}

fn wakeup_pending(state: &ControlState, booking: u64) -> bool {
    state.mail().pending().any(|(_, post)| {
        matches!(post.sender, Sender::Wakeup { booking: pending, .. } if pending == booking)
    })
}

/// Classify pending posts on reopen: interrupted, imported, or discarded. One that is dismissed
/// is not interrupted, whatever waits unread.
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
            Sender::Wakeup { .. } | Sender::Surface => imported.push(id),
            // The caller reserves it: it is still to be read.
            Sender::Server => {}
            Sender::Command(_) | Sender::Seed(SeedKind::Continue) => discarded.push(id),
        }
    }
    (interrupted && !mail.is_dismissed(), imported, discarded)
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
