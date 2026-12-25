//! The judge of a window's acts. Under one lock it drops a repeat, refuses what
//! cannot be done, or carries the act out and writes its line, so that no act
//! is done twice.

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

/// Whose act this is, and which of theirs.
pub(crate) struct Asked {
    pub(crate) window: Token,
    pub(crate) act: u64,
}

pub(crate) enum Deed {
    Post(String),
    Command(Command),
    /// Take back the queued human prompts.
    Recall,
    /// Stop the job and take them back.
    Stop(JobId),
}

/// Why an act was not done.
#[derive(Debug)]
pub(crate) enum Declined {
    Ended(AgentId),
    /// The job to stop is not open.
    Over,
    /// No prompt is queued.
    Nothing,
    Failed(Unavailable),
}

impl fmt::Display for Declined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(id) => write!(f, "agent {id} has ended; nothing was done"),
            Self::Over => f.write_str("that job is over; nothing was stopped"),
            Self::Nothing => f.write_str("no prompt is queued; nothing was taken back"),
            Self::Failed(why) => write!(
                f,
                "the run could not record the act: {why}; inspect or resume the run before retrying"
            ),
        }
    }
}

impl Run {
    /// See [`crate::port::Port::act`].
    pub(crate) fn judge(
        &self,
        asked: Asked,
        agent: AgentId,
        deed: Deed,
    ) -> Result<Option<u64>, Declined> {
        let declined = |why| match why {
            Unavailable::Ended => Declined::Ended(agent),
            failed @ Unavailable::Failed(_) => Declined::Failed(failed),
        };
        let mut guard = self.lock().map_err(declined)?;
        let Asked { window, act } = asked;
        if guard.log.asked(&window).is_some_and(|last| act <= last) {
            return Ok(None);
        }
        let _ = guard.desk(agent).map_err(declined)?;
        let (does, extra) = match deed {
            Deed::Post(text) => {
                let sender = LocalSender::Human;
                let post = LocalPost { sender, text };
                (Some(LocalControl::Posted(post)), None)
            }
            Deed::Command(command) => {
                let (post, extra) = command.post();
                (Some(LocalControl::Posted(post)), Some(extra))
            }
            Deed::Recall => {
                let withdrawn = guard.withdrawal(agent).ok_or(Declined::Nothing)?;
                (Some(withdrawn), None)
            }
            Deed::Stop(job) => {
                if !guard.stoppable(agent, Some(job)) {
                    return Err(Declined::Over);
                }
                guard.interrupt(agent);
                (guard.withdrawal(agent), None)
            }
        };
        let rows = NonEmpty {
            first: LocalControl::Asked { window, act },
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
    pub(crate) fn act(&self, deed: Deed) -> Result<PostId, Declined> {
        let window = Token::mint().expect("a token");
        let asked = Asked { window, act: 1 };
        let line = self.run().judge(asked, self.id(), deed)?;
        let line = line.expect("a new window's first act");
        self.run().certify(line).map_err(Declined::Failed)?;
        Ok(PostId::at(line))
    }

    pub(crate) fn say(&self, text: &str) -> Result<PostId, Declined> {
        self.act(Deed::Post(text.into()))
    }

    pub(crate) fn queued(&self) -> Vec<String> {
        self.inspect(|view| match view.desk {
            Some(desk) if view.is_live() => listed(waiting(view.mail(), desk), true),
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
        match self.act(Deed::Recall) {
            Ok(_) => Ok(texts),
            Err(Declined::Nothing) => Ok(Vec::new()),
            Err(why) => Err(why),
        }
    }

    /// The texts a window that stops `job` gets back; `None` if it is not open.
    pub(crate) fn stop(&self, job: JobId) -> Result<Option<Vec<String>>, Declined> {
        let texts = self.recallable();
        match self.act(Deed::Stop(job)) {
            Ok(_) => Ok(Some(texts)),
            Err(Declined::Over) => Ok(None),
            Err(why) => Err(why),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
