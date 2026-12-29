//! The run judges window actions under one lock. It drops void ones, refuses
//! actions it cannot carry out, and writes a line for each action it takes.

use super::PostDetail;
use super::run::{Run, State};
#[cfg(test)]
use super::{AgentAddress, mailbox::waiting};
use crate::provider::Pick;
use crate::record::{
    AgentCommand, AgentId, ControlState, JobId, LocalControl, LocalPost, LocalRow, LocalSender,
    NonEmpty, Proposal, Sandbox, Token, Unavailable, UserMessage, Verb,
};
#[cfg(test)]
use crate::record::{PostId, listed, said};
use std::sync::Arc;
use thiserror::Error;

/// A window and its action number identify a request.
pub(crate) struct ActionId {
    pub(crate) window: Token,
    pub(crate) action: u64,
}

pub(crate) enum UserAction {
    Post(UserMessage),
    Command(AgentCommand),
    Model(Pick),
    /// Take back the queued human prompts.
    Recall,
    /// Stop the job the window saw, or, where it saw none, the command or waking in
    /// hand; and take them back.
    Stop(Option<JobId>),
    /// The answer to the change of a config file that the agent asked for in `line`: what it is
    /// told, and the `sandbox` that the exarchate has since.
    Answer {
        line: u64,
        sandbox: Option<Sandbox>,
        told: String,
    },
}

/// The post that queues a command.
fn queued(verb: Verb, text: String) -> LocalControl {
    let sender = LocalSender::Command(verb);
    LocalControl::Posted(LocalPost {
        sender,
        text,
        pictures: Vec::new(),
    })
}

/// The most pictures that wait for an agent, so that no request grows too large.
const MOST_WAITING: usize = 4;

/// The reason the action was refused.
#[derive(Debug, Error)]
pub(crate) enum Declined {
    #[error("agent {0} has ended; nothing was done")]
    Ended(AgentId),
    /// What the window saw is not what there is to stop.
    #[error("that work is over; nothing was stopped")]
    JobEnded,
    /// No prompt is queued.
    #[error("no prompt is queued; nothing was taken back")]
    Nothing,
    #[error(
        "{0} cannot see pictures, so the message was not sent: choose a model that can, or send \
         it without them"
    )]
    Blind(String),
    #[error(
        "with this message {0} pictures would wait for the agent, and at most {MOST_WAITING} may, \
         so it was not sent: send fewer, or send it once the agent has read what waits"
    )]
    Crowded(usize),
    #[error("the run could not record the act: {0}; inspect or resume the run before retrying")]
    Failed(Unavailable),
}

impl Run {
    /// The change of a config file that `agent` asks for, and the line that made it.
    pub(crate) fn proposal(&self, agent: AgentId) -> Option<(u64, Arc<Proposal>)> {
        let guard = self.lock().ok()?;
        let (line, asked) = guard.log.control(agent)?.proposal()?;
        let asked = Arc::clone(asked);
        drop(guard);
        Some((line, asked))
    }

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
        // What it answers is done by now.
        let done = matches!(action, UserAction::Answer { .. });
        if !done && guard.void.get(&window).is_some_and(|&void| number <= void) {
            return Ok(None);
        }
        let _ = guard.live_agent(agent).map_err(declined)?;
        let one = |control| (vec![control], None);
        let (does, extra) = match action {
            UserAction::Post(UserMessage { text, pictures }) => {
                guard.takes(agent, pictures.len())?;
                let sender = LocalSender::Human;
                let post = LocalPost {
                    sender,
                    text,
                    pictures,
                };
                one(LocalControl::Posted(post))
            }
            UserAction::Command(command) => {
                let text = command.to_string();
                one(queued(Verb::Other(command), text))
            }
            UserAction::Model(pick) => {
                let text = format!("/model {}", pick.choice.model);
                let post = queued(Verb::Model, text);
                (vec![post], Some(PostDetail::Model(pick)))
            }
            UserAction::Recall => {
                let withdrawn = guard.withdrawal(agent).ok_or(Declined::Nothing)?;
                one(withdrawn)
            }
            UserAction::Stop(seen) => {
                if guard.job(agent) != seen || !guard.stoppable(agent) {
                    return Err(Declined::JobEnded);
                }
                guard.interrupt(agent);
                (guard.withdrawal(agent).into_iter().collect(), None)
            }
            UserAction::Answer {
                line,
                sandbox,
                told,
            } => {
                let asked = guard.log.control(agent).and_then(ControlState::proposal);
                // None after a clear, whose new conversation knows nothing of it.
                let (over, told) = (asked.is_some_and(|(at, _)| at == line), asked.map(|_| told));
                let post = |told| LocalPost {
                    sender: LocalSender::Surface,
                    text: format!("[EXARCH // {told}]"),
                    pictures: Vec::new(),
                };
                let rows = (over.then_some(LocalControl::Proposed(None)).into_iter())
                    .chain(sandbox.map(LocalControl::Sandboxed))
                    .chain(told.map(|told| LocalControl::Posted(post(told))));
                (rows.collect(), None)
            }
        };
        let rows = NonEmpty {
            first: LocalControl::Asked {
                window,
                action: number,
            },
            rest: does,
        };
        let commit = guard
            .local(agent, rows.map(LocalRow::Control), None, extra)
            .map_err(declined)?;
        drop(guard);
        crate::crash::hit(crate::crash::Point::ActCommitted);
        Ok(Some(commit.number()))
    }
}

impl State {
    /// Refuse `sent` pictures that the living `agent` cannot be sent.
    fn takes(&self, agent: AgentId, sent: usize) -> Result<(), Declined> {
        if sent == 0 {
            return Ok(());
        }
        let control = self.log.control(agent).expect("a living agent");
        let selected = control.model().selected();
        if !selected.sees {
            return Err(Declined::Blind(selected.model.clone()));
        }
        let waiting = (control.mail().pending()).map(|(_, post)| post.pictures.len());
        let all = sent + waiting.sum::<usize>();
        if all > MOST_WAITING {
            return Err(Declined::Crowded(all));
        }
        Ok(())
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
            Some(live) if view.is_live() => listed(waiting(view.mail(), live)),
            _ => Vec::new(),
        })
        .unwrap_or_default()
    }

    fn recallable(&self) -> Vec<String> {
        self.inspect(|view| {
            let said = said(view.mail().pending(), |_| true);
            said.map(|message| message.to_string()).collect()
        })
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
