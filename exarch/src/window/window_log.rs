//! The window's fold of the run log: the ledger, and what it does not keep.

use crate::provider::Usage;
use crate::record::{
    AgentCommand, AgentId, Commit, Control, Cursor, JobId, Ledger, ModelSelection, Pins, PostId,
    Proposal, Record, Sender, Transcript, UserMessage, Verb, listed, said,
};
use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

struct WindowAgent {
    name: String,
    /// The stamp of its birth, then of its latest exchange.
    worked: u64,
}

pub struct WindowLog {
    ledger: Ledger,
    heads: BTreeMap<AgentId, WindowAgent>,
}

impl WindowLog {
    pub(crate) fn new() -> Self {
        Self {
            ledger: Ledger::new(),
            heads: BTreeMap::new(),
        }
    }

    /// As [`Ledger::read`].
    ///
    /// # Errors
    /// As [`Ledger::read`].
    pub(crate) fn read(
        &mut self,
        line: &[u8],
        before: impl FnOnce(&Ledger, &[Commit]),
    ) -> io::Result<Vec<Commit>> {
        let commits = self.ledger.read(line, before)?;
        for commit in &commits {
            self.note(commit);
        }
        Ok(commits)
    }

    fn note(&mut self, commit: &Commit) {
        let (agent, at) = (commit.agent(), commit.at_unix_ms());
        let has = |wanted: fn(&Record) -> bool| {
            commit.records().iter().any(|record| wanted(record.value()))
        };
        if let Some(name) = commit
            .records()
            .iter()
            .find_map(|record| match record.value() {
                Record::Control(Control::SessionStarted { started, .. }) => Some(&started.name),
                _ => None,
            })
        {
            let head = WindowAgent {
                name: name.clone(),
                worked: at,
            };
            drop(self.heads.insert(agent, head));
        }
        // Match the live state: an exarch opening or accepted prompt counts, not steering.
        let exchange = has(|row| matches!(row, Record::Control(Control::JobOpened)))
            || has(|row| matches!(row, Record::Control(Control::Taken { .. })))
                && has(|row| matches!(row, Record::Transcript(Transcript::UserPrompt { .. })));
        if exchange && let Some(head) = self.heads.get_mut(&agent) {
            head.worked = at;
        }
    }

    pub fn written(&self) -> Cursor {
        self.ledger.written()
    }

    /// Whether `--resume` would open again what this has seen, once it is over.
    pub(crate) fn resumable(&self) -> bool {
        self.said() && self.ledger.forest().answers()
    }

    /// Whether a human has said anything to an agent.
    pub(crate) fn said(&self) -> bool {
        self.ledger.spoken() > 0
    }

    pub(crate) fn is_open(&self, agent: AgentId) -> bool {
        self.ledger
            .forest()
            .get(agent)
            .is_some_and(|node| node.is_open())
    }

    /// Whether `agent` is the one open agent without a parent.
    #[must_use]
    pub fn only_root(&self, agent: AgentId) -> bool {
        self.ledger.forest().open_roots().eq([agent])
    }

    pub(crate) fn name(&self, agent: AgentId) -> Option<&str> {
        self.heads.get(&agent).map(|head| head.name.as_str())
    }

    /// Return the parent if `agent` is a helper.
    pub(crate) fn parent(&self, agent: AgentId) -> Option<AgentId> {
        self.ledger.forest().get(agent)?.lineage.parent()
    }

    #[must_use]
    pub fn job(&self, agent: AgentId) -> Option<JobId> {
        self.ledger.control(agent)?.mail().job()
    }

    pub(crate) fn pins(&self, agent: AgentId) -> Option<&Pins> {
        Some(self.ledger.control(agent)?.pins())
    }

    pub(crate) fn proposal(&self, agent: AgentId) -> Option<(u64, &Proposal)> {
        let (line, asked) = self.ledger.control(agent)?.proposal()?;
        Some((line, asked))
    }

    pub fn selected(&self, agent: AgentId) -> Option<&ModelSelection> {
        Some(self.ledger.control(agent)?.model().selected())
    }

    /// The human prompts and the commands not yet taken, oldest first.
    pub(crate) fn queued(&self, agent: AgentId) -> Vec<String> {
        (self.ledger.control(agent)).map_or_default(|control| listed(control.mail().pending()))
    }

    /// The human prompts that a recall would take back.
    #[must_use]
    pub fn recallable(&self, agent: AgentId) -> Vec<String> {
        let messages = self.recallable_of(agent, |_| true);
        messages.iter().map(ToString::to_string).collect()
    }

    /// Those of them that are one `of` these.
    pub(super) fn recallable_of(
        &self,
        agent: AgentId,
        of: impl Fn(PostId) -> bool,
    ) -> Vec<UserMessage> {
        (self.ledger.control(agent))
            .map_or_default(|control| said(control.mail().pending(), of).collect())
    }

    /// Whether a command of `agent` that `is` such, whoever gave it, waits to be taken up.
    #[must_use]
    pub fn waits(&self, agent: AgentId, is: fn(&Verb) -> bool) -> bool {
        self.ledger.control(agent).is_some_and(|control| {
            (control.mail().pending())
                .any(|(_, post)| matches!(&post.sender, Sender::Command(verb) if is(verb)))
        })
    }

    /// No open job, nothing pending but changes of folders, no reply awaited, and no helper's
    /// booking. What a listener is yet to read or ring is no work of its own.
    #[must_use]
    pub fn at_rest(&self, agent: AgentId) -> bool {
        let node = self.ledger.forest().get(agent);
        let listens = node.is_some_and(|node| node.lineage.listens());
        self.ledger.control(agent).is_some_and(|control| {
            let mail = control.mail();
            mail.job().is_none()
                && (mail.pending()).all(|(_, post)| match post.sender {
                    Sender::Command(Verb::Other(AgentCommand::Folder(_))) => true,
                    Sender::Server | Sender::Wakeup { .. } => listens,
                    // A helper takes it up only in its next job.
                    Sender::Surface => !listens && self.parent(agent).is_some(),
                    _ => false,
                })
                && !self.ledger.waits(agent)
                && (listens || self.parent(agent).is_none() || control.schedules().is_empty())
        })
    }

    /// Since its latest exchange, at the run's time `now`.
    pub(crate) fn idle(&self, agent: AgentId, now: u64) -> Duration {
        self.heads.get(&agent).map_or(Duration::ZERO, |head| {
            Duration::from_millis(now.saturating_sub(head.worked))
        })
    }

    pub(crate) fn usage(&self) -> Usage {
        self.ledger.usage()
    }

    /// As [`Ledger::spent`].
    pub(crate) fn spent(&self) -> Usage {
        self.ledger.spent()
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(in crate::window) mod tests;
