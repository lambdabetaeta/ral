//! The judge of a window's acts. Under one lock it drops a repeat, refuses what
//! cannot be done, or carries the act out and writes its line, so that no act
//! is done twice.

use super::Command;
use super::run::Run;
use crate::record::{
    AgentId, JobId, LocalControl, LocalPost, LocalRow, LocalSender, NonEmpty, Token, Unavailable,
};
use std::fmt;

/// Whose act this is, and which of theirs.
pub(crate) struct Asked {
    pub(crate) window: Token,
    pub(crate) act: u64,
}

#[cfg_attr(not(test), expect(dead_code, reason = "the window is to act"))]
pub(crate) enum Deed {
    Post(String),
    Command(Command),
    /// Take back the queued human prompts. Of this life of the run only.
    Recall {
        life: u64,
    },
    /// Stop `job` and take them back. Of this life of the run only.
    Stop {
        life: u64,
        job: JobId,
    },
}

/// Why an act was not done.
#[derive(Debug)]
pub(crate) enum Declined {
    Ended(AgentId),
    /// The job to stop is not open.
    Over,
    /// No prompt is queued.
    Nothing,
    /// The act was meant for another life of the run.
    Life,
    Failed(Unavailable),
}

impl fmt::Display for Declined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(id) => write!(f, "agent {id} has ended; nothing was done"),
            Self::Over => f.write_str("that job is over; nothing was stopped"),
            Self::Nothing => f.write_str("no prompt is queued; nothing was taken back"),
            Self::Life => f.write_str("the run has been restarted since; nothing was done"),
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
        if let Deed::Recall { life } | Deed::Stop { life, .. } = &deed
            && *life != self.life()
        {
            return Err(Declined::Life);
        }
        let _ = guard.desk(agent).map_err(declined)?;
        let (does, extra) = match deed {
            Deed::Post(text) => {
                let sender = LocalSender::Human { preface: None };
                let post = LocalPost { sender, text };
                (Some(LocalControl::Posted(post)), None)
            }
            Deed::Command(command) => {
                let (post, extra) = command.post();
                (Some(LocalControl::Posted(post)), Some(extra))
            }
            Deed::Recall { .. } => {
                let withdrawn = guard.withdrawal(agent).1.ok_or(Declined::Nothing)?;
                (Some(withdrawn), None)
            }
            Deed::Stop { job, .. } => {
                if !guard.stoppable(agent, Some(job)) {
                    return Err(Declined::Over);
                }
                guard.interrupt(agent);
                (guard.withdrawal(agent).1, None)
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
        Ok(Some(commit.number()))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
