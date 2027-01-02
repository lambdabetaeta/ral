//! The exarchate judges window actions under one lock. It drops void ones, refuses
//! actions it cannot carry out, and writes a line for each action it takes.

#[cfg(test)]
use super::{AgentAddress, mailbox::waiting};
use super::{Exarchate, State};
use crate::record::{
    AgentCommand, AgentId, ControlState, Dismisser, JobId, Lineage, LocalControl, LocalPost,
    LocalRow, LocalSender, NonEmpty, PostId, Proposal, Sender, Token, Unavailable, UserMessage,
};
#[cfg(test)]
use crate::record::{listed, said};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

/// A window and its action number identify a request.
pub(crate) struct ActionId {
    pub(crate) window: Token,
    pub(crate) action: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum UserAction {
    Post(UserMessage),
    Command(AgentCommand),
    /// Take back the queued human prompts.
    Recall,
    /// Stop the job the window saw, or, where it saw none, the command in
    /// hand; and take them back.
    Stop(Option<JobId>),
    /// Have the agent and all below it do nothing until they are woken.
    Dismiss,
    /// The person's answer to the change of a config file that the agent asked for in `line`.
    Answer {
        line: u64,
        yes: bool,
    },
}

impl fmt::Display for UserAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Post(message) => write!(f, "the prompt: {message}"),
            Self::Command(command) => command.fmt(f),
            Self::Recall => f.write_str("taking queued prompts back"),
            Self::Stop(_) => f.write_str("a Stop, which takes queued prompts back"),
            Self::Dismiss => f.write_str("/dismiss"),
            Self::Answer { yes: true, .. } => f.write_str("your yes to a change of the config"),
            Self::Answer { yes: false, .. } => f.write_str("your no to a change of the config"),
        }
    }
}

fn posted(sender: LocalSender, message: impl Into<UserMessage>) -> LocalControl {
    let UserMessage { text, pictures } = message.into();
    LocalControl::Posted(LocalPost {
        sender,
        text,
        pictures,
    })
}

/// What the agent that asked for a change of the config is told that the person said.
fn answer(done: bool, said: &str) -> LocalControl {
    let told = format!("[EXARCH // The person said {said}]");
    posted(LocalSender::Answer { done }, told)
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
        "{0} is the session's first agent, and stays: /clear starts it afresh, and /quit ends the \
         session, which `--resume` takes up again"
    )]
    First(Arc<str>),
    #[error("`{0}` was dismissed: write to it to wake it")]
    Dismissed(Arc<str>),
    #[error("that change was answered already, or another took its place; nothing was done")]
    Answered,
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
    #[error("the exarchate could not record the act: {0}; inspect or resume it before retrying")]
    Failed(Unavailable),
}

impl Exarchate {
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
        if guard.void.get(&window).is_some_and(|&void| number <= void) {
            return Ok(None);
        }
        let name = Arc::clone(&guard.live_agent(agent).map_err(declined)?.who.name);
        let dismissed = (guard.log.control(agent)).is_some_and(|of| of.mail().is_dismissed());
        let does = match action {
            UserAction::Post(message) => {
                guard.takes(agent, message.pictures.len())?;
                vec![posted(LocalSender::Human, message)]
            }
            UserAction::Command(_) if dismissed => return Err(Declined::Dismissed(name)),
            UserAction::Command(command) => {
                let text = command.to_string();
                vec![posted(LocalSender::Command(command), text)]
            }
            UserAction::Dismiss => {
                if guard.log.node(agent).map(|node| node.lineage) == Some(Lineage::Start) {
                    return Err(Declined::First(name));
                }
                let by = Dismisser::Person {
                    window,
                    action: number,
                };
                let (line, _) = guard.dismiss(by, agent).map_err(declined)?;
                return Ok(Some(line));
            }
            UserAction::Recall => {
                vec![guard.withdrawal(agent).ok_or(Declined::Nothing)?]
            }
            UserAction::Stop(seen) => {
                if guard.job(agent) != seen || !guard.stoppable(agent, true) {
                    return Err(Declined::JobEnded);
                }
                let stop = guard.withdrawal(agent).into_iter();
                stop.chain([guard.strike(agent)]).collect()
            }
            UserAction::Answer { line, yes } => {
                let asked = guard.log.control(agent).and_then(ControlState::proposal);
                let (_, proposal) = asked
                    .filter(|&(at, _)| at == line)
                    .ok_or(Declined::Answered)?;
                let of = proposal.of;
                // A yes is read only if a resume finds no second line.
                let said = if yes {
                    format!(
                        "yes to your change of {of}, and exarch ended before it said whether that \
                         was done. Your prompt says what you have now; ask again for what is \
                         missing."
                    )
                } else {
                    format!("no to your change of {of}.")
                };
                vec![LocalControl::Proposed(None), answer(!yes, &said)]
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
            .local(agent, rows.map(LocalRow::Control), None, None)
            .map_err(declined)?;
        drop(guard);
        crate::crash::hit(crate::crash::Point::ActCommitted);
        Ok(Some(commit.number()))
    }

    /// Say what came of the yes in line `yes`: the line that does, or `None` if a clear or a close
    /// has taken that post, or the exarchate has failed.
    pub(crate) fn answered(&self, agent: AgentId, yes: u64, said: &str) -> Option<u64> {
        let mut guard = self.lock().ok()?;
        let post = PostId::at(yes);
        let _ = guard.log.post(agent, post)?;
        let posts = NonEmpty::one(post);
        let rows = NonEmpty {
            first: LocalControl::Taken { posts },
            rest: vec![answer(true, said)],
        };
        let commit = guard.local(agent, rows.map(LocalRow::Control), None, None);
        drop(guard);
        Some(commit.ok()?.number())
    }
}

impl State {
    /// Refuse `sent` pictures that the living `agent` cannot be sent.
    fn takes(&self, agent: AgentId, sent: usize) -> Result<(), Declined> {
        if sent == 0 {
            return Ok(());
        }
        let control = self.log.control(agent).expect("a living agent");
        let picks = (control.mail().pending()).filter_map(|(_, post)| match &post.sender {
            Sender::Command(AgentCommand::Model(named)) => Some((&named.model, named.sees())),
            _ => None,
        });
        let selected = control.model().selected();
        let (model, sees) = picks.last().unwrap_or((&selected.model, selected.sees));
        if !sees {
            return Err(Declined::Blind(model.clone()));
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
        let line = self.exarchate().judge(id, self.id(), action)?;
        let line = line.expect("a new window's first act");
        self.exarchate().certify(line).map_err(Declined::Failed)?;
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
