//! The agents family of the enquiries.

use crate::agent::roster::{listing, summary};
use crate::agent::spawn::{self, Asker, BirthError};
use crate::bus::{Actor, AgentAddress, DismissError, Refused, StopAttempt};
use crate::enquiry::{AgentsRequest, Deposit, Message, Watch};
use crate::failure::{AgentFailure, ExarchFailure, reason};
use crate::mcp::Server;
use crate::record::{AgentId, BirthKind, Cause, Listening, Status};
use crate::shell_eval;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::protocol::RecordedGrants;
use ral_core::shell::runtime::no_enquiry_handler;

use super::{Dispatch, EnquiryAction, recording, refuse};

/// What was done, of whom, and who was born of it.
pub(super) type Act = (EnquiryAction, Option<String>, Option<AgentId>);

/// The act is what stands, though the answer be an error.
pub(crate) fn answer(by: Asker<'_>, asked: AgentsRequest) -> (Result<FOValue, Error>, Option<Act>) {
    let mut done = None;
    let stood = match asked {
        AgentsRequest::List => return (Ok(listing(by.actor, by.fleet).encode()), None),
        AgentsRequest::Read(name) => return (read(by.actor, name), None),
        AgentsRequest::Start(start) => {
            let name = start.spec.name.0.clone();
            let task = Ok(start.spec.prompt.clone());
            let row = Dispatch::row(EnquiryAction::Spawn, Some(&name), task);
            let child = spawn::helper(by, start, row);
            born(by, child, &name, "exarch-agents `start", &mut done)
        }
        AgentsRequest::Listen((on, grants)) if by.turn.is_some() => {
            let name = on.name.0.clone();
            let child = listener(by, on, grants);
            born(by, child, &name, "exarch-agents `listen", &mut done)
        }
        AgentsRequest::Listen(_) | AgentsRequest::Reply(_) => Err(no_enquiry_handler()),
        AgentsRequest::Message(asked) => message(by, asked, &mut done),
        AgentsRequest::Stop(name) => stop(by, &name, &mut done),
        AgentsRequest::Dismiss(name) => dismiss(by, &name, &mut done),
    };
    let summary = stood.map(|()| summary(by.actor, by.fleet).encode());
    (summary, done)
}

/// Write the refusal's row; the act did not happen.
fn refused(by: Asker<'_>, act: EnquiryAction, subject: &str, error: Error) -> Error {
    let row = Dispatch::row(act, Some(subject), Err(reason(&error)));
    (by.actor.side_row(row).err()).map_or(error, |why| recording(&why))
}

/// Start the agent that listens. The server gives the cursor, so what it refuses is told at
/// once.
fn listener(by: Asker<'_>, on: Watch, grants: RecordedGrants) -> Result<AgentId, BirthError> {
    let Watch {
        server,
        event,
        arguments,
        name,
        model,
        prompt,
    } = on;
    let (reserved, provider) = spawn::admitted(by, &name.0, &model)?;
    let launch = &by.fleet.launch;
    let polled = Server::at(&server, &launch.policy.mcp_token, by.within)
        .and_then(|server| server.poll(&event, &arguments, None))
        .map_err(|why| super::failure(&ExarchFailure::Mcp(why)))?;
    let on = Listening {
        server,
        event,
        arguments,
        cursor: polled.cursor,
        prompt,
    };
    let row = Dispatch::row(EnquiryAction::Spawn, Some(&name.0), Ok(on.source()));
    let born = (reserved, provider, launch.recipe().fresh(grants, false));
    spawn::child(by, born, BirthKind::Listener(Box::new(on)), row)
}

fn born(
    by: Asker<'_>,
    born: Result<AgentId, BirthError>,
    name: &str,
    asked: &str,
    done: &mut Option<Act>,
) -> Result<(), Error> {
    let act = EnquiryAction::Spawn;
    let (newborn, answer) = match born {
        Ok(id) => (id, Ok(())),
        Err(BirthError::Refused(why)) => {
            return Err(refused(by, act, name, why.with_context(asked)));
        }
        Err(BirthError::Committed { id, cause }) => (id, Err(recording(&cause))),
    };
    *done = Some((act, Some(name.into()), Some(newborn)));
    answer
}

fn stop(by: Asker<'_>, name: &str, done: &mut Option<Act>) -> Result<(), Error> {
    let act = EnquiryAction::Stop;
    let row = |outcome| Dispatch::row(act, Some(name), outcome);
    let Ok(found) = by.fleet.log.named(name) else {
        let declined = row(Err("no live agent by that name".into()));
        return by.actor.side_row(declined).map_err(|why| recording(&why));
    };
    if !found.who().is_below(by.actor.id()) {
        let error = agent_failure(AgentFailure::NotDescendant(name.into()));
        return Err(refused(by, act, name, error));
    }
    let outcome = |attempt| match attempt {
        StopAttempt::Stopped => {
            Ok("its current exchange is cancelled; its own agents work on".into())
        }
        StopAttempt::AtRest => Err("it is at rest, or does what the person asked".into()),
        StopAttempt::Ended => Err("it had already ended".into()),
    };
    let attempt = (by.actor)
        .stop_descendant(&found, |attempt| row(outcome(attempt)))
        .map_err(|why| recording(&why))?;
    *done = (attempt == StopAttempt::Stopped).then(|| (act, Some(name.into()), None));
    Ok(())
}

fn dismiss(by: Asker<'_>, name: &str, done: &mut Option<Act>) -> Result<(), Error> {
    let act = EnquiryAction::Dismiss;
    let found = (by.actor.run()).helper(by.actor.id(), name, |_, _| ());
    let Some((helper, ())) = found.map_err(|why| recording(&why))? else {
        let error = agent_failure(AgentFailure::NotOwned(name.into()));
        return Err(refused(by, act, name, error));
    };
    let dismissed = by.actor.dismiss(helper, |dismissed| {
        let ended = || "it had already ended".into();
        let outcome = dismissed.then(String::new).ok_or_else(ended);
        Dispatch::row(act, Some(name), outcome)
    });
    let stands = matches!(dismissed, Ok(true) | Err(DismissError::Uncertified(_)));
    *done = stands.then(|| (act, Some(name.into()), None));
    match dismissed {
        Ok(_) => by.actor.await_release(helper, by.within),
        Err(DismissError::Uncertified(why) | DismissError::NotDismissed(why)) => {
            return Err(recording(&why));
        }
    }
    Ok(())
}

fn message(
    by: Asker<'_>,
    Message { to: name, text }: Message,
    done: &mut Option<Act>,
) -> Result<(), Error> {
    let act = EnquiryAction::Message;
    let to = match by.fleet.log.named(&name) {
        Ok(to) if !to.who().listens() => to,
        found => {
            let why = if found.is_ok() {
                AgentFailure::Listens(name.clone())
            } else {
                AgentFailure::NoLiveAgent(name.clone())
            };
            return Err(refused(by, act, &name, agent_failure(why)));
        }
    };
    let outcome = by.actor.message(&to, &text, |posted| {
        let posted = posted
            .map(|()| text.clone())
            .map_err(|why| reason(&message_error(&to, why)));
        Dispatch::row(act, Some(&name), posted)
    });
    let stands = matches!(outcome, Ok(()) | Err(Refused::Unsynced(_)));
    *done = stands.then_some((act, Some(name), None));
    outcome.map_err(|why| message_error(&to, &why))
}

impl Dispatch<'_> {
    pub(super) fn agent_reply(&mut self, value: FOValue) -> Result<FOValue, Error> {
        let act = EnquiryAction::Reply;
        let display = shell_eval::ral_value_to_text(&value).unwrap_or_default();
        let payload = if display.is_empty() {
            "(empty reply)".into()
        } else {
            display
        };
        let row = Self::row(act, None, Ok(payload));
        let paid = self.owner.reply(value, row);
        if let Err(why) = paid.map_err(|why| recording(&why))? {
            let why = agent_failure(why);
            return Err(refuse(&mut self.body.log, act, None, why));
        }
        self.stood(act, None, None);
        Ok(summary(self.owner, self.fleet).encode())
    }
}

fn read(actor: &Actor, name: String) -> Result<FOValue, Error> {
    let unavailable = |why: crate::record::Unavailable| {
        agent_failure(AgentFailure::ReplyUnavailable {
            name: name.clone(),
            cause: why.failure(),
        })
    };
    let parent = actor.id();
    let (_, status) = (actor.run())
        .helper(parent, &name, |mail, live| {
            let status = mail.status();
            let pending = mail.answering()
                || mail.owes(Some(parent))
                || (status.is_none() && mail.job().is_some());
            if live && pending {
                return Err(AgentFailure::ReplyPending(name.clone()));
            }
            status
                .cloned()
                .ok_or_else(|| AgentFailure::ReplyAbsent(name.clone()))
        })
        .map_err(unavailable)?
        .ok_or_else(|| agent_failure(AgentFailure::NotOwned(name.clone())))?;
    let (commit, status) = status.map_err(agent_failure)?;
    actor.run().certify(commit).map_err(unavailable)?;
    match status {
        Status::Replied(reply) => Ok(Deposit { name, reply }.encode()),
        Status::Stopped => Err(agent_failure(AgentFailure::ReplyStopped(name))),
        Status::Failed(Cause::Refused(fault)) => Err(fault.into_error()),
        Status::Failed(cause) => Err(agent_failure(AgentFailure::ReplyFailed {
            name,
            cause: Box::new(cause),
        })),
    }
}

fn message_error(to: &AgentAddress, why: &Refused) -> Error {
    let name = to.name().to_owned();
    agent_failure(match why {
        Refused::Ended => AgentFailure::Ended(name),
        Refused::SelfTarget => AgentFailure::SelfMessage(name),
        Refused::Failed(why) => return recording(why),
        Refused::Unsynced(why) => AgentFailure::QueuedUnsynced {
            name,
            cause: why.failure(),
        },
        Refused::Resting => AgentFailure::Resting {
            name,
            parent: to
                .parent()
                .expect("a resting helper has a parent")
                .name
                .to_string(),
        },
    })
}

fn agent_failure(cause: AgentFailure) -> Error {
    super::failure(&ExarchFailure::Agent(cause))
}
