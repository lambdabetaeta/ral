//! The run judges window actions under one lock. It drops void ones, refuses
//! actions it cannot carry out, and writes a line for each action it takes.

use super::Command;
use super::run::Run;
#[cfg(test)]
use super::{AgentAddress, mailbox::waiting};
use crate::record::{
    AgentId, JobId, LocalControl, LocalPost, LocalRow, LocalSender, NonEmpty, Token, Unavailable,
};
#[cfg(test)]
use crate::record::{PostId, listed};
use std::fmt;

/// A window and its action number identify a request.
pub(crate) struct ActionId {
    pub(crate) window: Token,
    pub(crate) action: u64,
}

pub(crate) enum UserAction {
    Post(String),
    Command(Command),
    /// Take back the queued human prompts.
    Recall,
    /// Stop the job the window saw, or, where it saw none, the command or waking in
    /// hand; and take them back.
    Stop(Option<JobId>),
}

/// The reason the action was refused.
#[derive(Debug)]
pub(crate) enum Declined {
    Ended(AgentId),
    /// What the window saw is not what there is to stop.
    JobEnded,
    /// No prompt is queued.
    Nothing,
    Failed(Unavailable),
}

impl fmt::Display for Declined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(id) => write!(f, "agent {id} has ended; nothing was done"),
            Self::JobEnded => f.write_str("that work is over; nothing was stopped"),
            Self::Nothing => f.write_str("no prompt is queued; nothing was taken back"),
            Self::Failed(why) => write!(
                f,
                "the run could not record the act: {why}; inspect or resume the run before retrying"
            ),
        }
    }
}

impl Run {
    /// See [`crate::agent_directory::AgentDirectory::act`].
    pub(crate) fn judge(
        &self,
        id: ActionId,
        agent: AgentId,
        action: UserAction,
    ) -> Result<Option<u64>, Declined> {
        let declined = |why| match why {
            Unavailable::Ended => Declined::Ended(agent),
            failed @ Unavailable::Failed(_) => Declined::Failed(failed),
        };
        let mut guard = self.lock().map_err(declined)?;
        let ActionId {
            window,
            action: number,
        } = id;
        if guard.void.get(&window).is_some_and(|&void| number <= void) {
            return Ok(None);
        }
        let _ = guard.live_agent(agent).map_err(declined)?;
        let (does, extra) = match action {
            UserAction::Post(text) => {
                let sender = LocalSender::Human;
                let post = LocalPost { sender, text };
                (Some(LocalControl::Posted(post)), None)
            }
            UserAction::Command(command) => {
                let (post, extra) = command.post();
                (Some(LocalControl::Posted(post)), Some(extra))
            }
            UserAction::Recall => {
                let withdrawn = guard.withdrawal(agent).ok_or(Declined::Nothing)?;
                (Some(withdrawn), None)
            }
            UserAction::Stop(seen) => {
                if guard.job(agent) != seen || !guard.stoppable(agent) {
                    return Err(Declined::JobEnded);
                }
                guard.interrupt(agent);
                (guard.withdrawal(agent), None)
            }
        };
        let rows = NonEmpty {
            first: LocalControl::Asked {
                window,
                action: number,
            },
            rest: does.into_iter().collect(),
        };
        let commit = guard
            .local(agent, rows.map(LocalRow::Control), None, extra)
            .map_err(declined)?;
        drop(guard);
        crate::crash::hit(crate::crash::Point::ActCommitted);
        Ok(Some(commit.number()))
    }
}

/// A test's way to act: as a window that acts once.
#[cfg(test)]
impl AgentAddress {
    pub(crate) fn act(&self, action: UserAction) -> Result<PostId, Declined> {
        let window = Token::mint().expect("a token");
        let id = ActionId { window, action: 1 };
        let line = self.run().judge(id, self.id(), action)?;
        let line = line.expect("a new window's first act");
        self.run().certify(line).map_err(Declined::Failed)?;
        Ok(PostId::at(line))
    }

    pub(crate) fn say(&self, text: &str) -> Result<PostId, Declined> {
        self.act(UserAction::Post(text.into()))
    }

    pub(crate) fn queued(&self) -> Vec<String> {
        self.inspect(|view| match view.live_agent {
            Some(live) if view.is_live() => listed(waiting(view.mail(), live), true),
            _ => Vec::new(),
        })
        .unwrap_or_default()
    }

    fn recallable(&self) -> Vec<String> {
        self.inspect(|view| listed(view.mail().pending(), false))
            .unwrap_or_default()
    }

    /// The texts a window that recalls gets back.
    pub(crate) fn recall(&self) -> Result<Vec<String>, Declined> {
        let texts = self.recallable();
        match self.act(UserAction::Recall) {
            Ok(_) => Ok(texts),
            Err(Declined::Nothing) => Ok(Vec::new()),
            Err(why) => Err(why),
        }
    }

    /// The texts a window that stops `job` gets back; `None` if it is not open.
    pub(crate) fn stop(&self, job: JobId) -> Result<Option<Vec<String>>, Declined> {
        let texts = self.recallable();
        match self.act(UserAction::Stop(Some(job))) {
            Ok(_) => Ok(Some(texts)),
            Err(Declined::JobEnded) => Ok(None),
            Err(why) => Err(why),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
