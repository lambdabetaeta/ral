//! The agents family of the enquiries.

use crate::agent::arrival::join;
use crate::agent::roster::summary;
use crate::agent::spawn::{self, BirthError};
use crate::bus::{AgentAddress, DismissError, Refused, StopAttempt};
use crate::enquiry::{Deposit, Message, Start, Watch};
use crate::failure::{AgentFailure, ExarchFailure, reason};
use crate::mcp::Server;
use crate::record::{BirthKind, Cause, Listening, Status};
use crate::shell_eval;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::protocol::RecordedGrants;

use super::{Dispatch, EnquiryAction, recording, refuse};

impl Dispatch<'_> {
    pub(super) fn launch(&mut self, start: Start) -> Result<FOValue, Error> {
        let name = start.spec.name.0.clone();
        let row = Self::row(
            EnquiryAction::Spawn,
            Some(&name),
            Ok(start.spec.prompt.clone()),
        );
        let born = spawn::helper(self.fleet, self.owner, self.body, start, &self.call, row);
        self.born(born, &name, "exarch-agents `start")
    }

    /// Start the agent that listens. The server gives the cursor, so what it refuses is told at
    /// once.
    pub(super) fn listen(&mut self, on: Watch, grants: RecordedGrants) -> Result<FOValue, Error> {
        let Watch {
            server,
            event,
            arguments,
            name,
            model,
            prompt,
        } = on;
        let born = spawn::admitted(self.fleet, self.owner, self.body, &name.0, &model)
            .and_then(|admitted| {
                let token = &self.fleet.launch.policy.mcp_token;
                let polled = Server::at(&server, token, &self.call)
                    .and_then(|server| server.poll(&event, &arguments, None))
                    .map_err(|why| super::failure(&ExarchFailure::Mcp(why)))?;
                Ok((admitted, polled.cursor))
            })
            .map_err(BirthError::from)
            .and_then(|((reserved, provider), cursor)| {
                let on = Listening {
                    server,
                    event,
                    arguments,
                    cursor,
                    prompt,
                };
                let row = Self::row(EnquiryAction::Spawn, Some(&name.0), Ok(on.source()));
                let shell = self.fleet.launch.recipe().fresh(grants, false);
                let born = (reserved, provider, shell);
                let kind = BirthKind::Listener(Box::new(on));
                spawn::child(
                    self.fleet, self.owner, self.body, born, &self.call, kind, row,
                )
            });
        self.born(born, &name.0, "exarch-agents `listen")
    }

    fn born(
        &mut self,
        born: Result<AgentAddress, BirthError>,
        name: &str,
        asked: &str,
    ) -> Result<FOValue, Error> {
        let (act, subject) = (EnquiryAction::Spawn, Some(name));
        match born {
            Ok(child) => self.stood(act, subject, Some(child.id())),
            Err(BirthError::Refused(why)) => {
                let why = why.with_context(asked);
                return Err(refuse(&mut self.body.log, act, subject, why));
            }
            Err(BirthError::Committed { id, cause }) => {
                self.stood(act, subject, Some(id));
                return Err(recording(&cause));
            }
        }
        Ok(self.summary())
    }

    fn summary(&self) -> FOValue {
        summary(self.owner.address(), self.fleet).encode()
    }

    pub(super) fn agent_stop(&mut self, name: &str) -> Result<FOValue, Error> {
        let act = EnquiryAction::Stop;
        let subject = Some(name);
        match self.fleet.log.named(name).ok() {
            None => {
                let why = "no live agent by that name".into();
                Self::decline(&mut self.body.log, act, subject, why)?;
            }
            Some(found) => {
                if !found.who().is_below(self.owner.address().id()) {
                    let error = agent_failure(AgentFailure::NotDescendant(name.into()));
                    return Err(refuse(&mut self.body.log, act, subject, error));
                }
                let outcome = |attempt| match attempt {
                    StopAttempt::Stopped => Ok("its current exchange is cancelled; \
                        its own agents work on"
                        .into()),
                    StopAttempt::AtRest => {
                        Err("it is at rest, or does what the person asked".into())
                    }
                    StopAttempt::Ended => Err("it had already ended".into()),
                };
                let attempt = self
                    .owner
                    .stop_descendant(&found, |attempt| Self::row(act, subject, outcome(attempt)))
                    .map_err(|why| recording(&why))?;
                if attempt == StopAttempt::Stopped {
                    self.stood(act, subject, None);
                }
            }
        }
        Ok(self.summary())
    }

    pub(super) fn agent_dismiss(&mut self, name: &str) -> Result<FOValue, Error> {
        let act = EnquiryAction::Dismiss;
        let subject = Some(name);
        let Some(helper) = self.body.nursery.named(name).cloned() else {
            let error = agent_failure(AgentFailure::NotOwned(name.into()));
            return Err(refuse(&mut self.body.log, act, subject, error));
        };
        let row = |committed| {
            let outcome = if committed {
                Ok(String::new())
            } else {
                Err("it had already ended".into())
            };
            Self::row(act, subject, outcome)
        };
        match self.owner.dismiss(&helper, row) {
            Ok(dismissed) => {
                join(self.body, helper.id());
                if dismissed {
                    self.stood(act, subject, None);
                }
            }
            Err(DismissError::Uncertified(why)) => {
                self.stood(act, subject, None);
                return Err(recording(&why));
            }
            Err(DismissError::NotDismissed(why)) => return Err(recording(&why)),
        }
        Ok(self.summary())
    }

    pub(super) fn message(
        &mut self,
        Message { to: name, text }: Message,
    ) -> Result<FOValue, Error> {
        let act = EnquiryAction::Message;
        let subject = Some(name.as_str());
        let Ok(to) = self.fleet.log.named(&name) else {
            let why = agent_failure(AgentFailure::NoLiveAgent(name.clone()));
            return Err(refuse(&mut self.body.log, act, subject, why));
        };
        if to.who().listens() {
            let why = agent_failure(AgentFailure::Listens(name.clone()));
            return Err(refuse(&mut self.body.log, act, subject, why));
        }
        let outcome = self.owner.message(&to, &text, |posted| {
            let posted = posted
                .map(|()| text.clone())
                .map_err(|why| reason(&message_error(&to, why)));
            Self::row(act, subject, posted)
        });
        if matches!(outcome, Ok(()) | Err(Refused::Unsynced(_))) {
            self.stood(act, subject, None);
        }
        outcome
            .map(|()| self.summary())
            .map_err(|why| message_error(&to, &why))
    }

    /// The loop takes the staged reply after this batch returns.
    pub(super) fn agent_reply(&mut self, value: FOValue) -> Result<FOValue, Error> {
        let unowed = self
            .owner
            .address()
            .inspect(|view| view.who().parent().is_none() && !view.owes())
            .map_err(|why| recording(&why))?;
        let act = EnquiryAction::Reply;
        if unowed {
            let error = agent_failure(AgentFailure::NoReturnRecipient);
            return Err(refuse(&mut self.body.log, act, None, error));
        }
        let display = shell_eval::ral_value_to_text(&value).unwrap_or_default();
        let payload = if display.is_empty() {
            "(empty reply)".into()
        } else {
            display
        };
        self.stand(None, act, None, payload)?;
        self.body.reply = Some(value);
        Ok(self.summary())
    }

    pub(super) fn agent_read(&self, name: String) -> Result<FOValue, Error> {
        let helper = self
            .body
            .nursery
            .named(&name)
            .ok_or_else(|| agent_failure(AgentFailure::NotOwned(name.clone())))?;
        let unavailable = |why: crate::record::Unavailable| {
            agent_failure(AgentFailure::ReplyUnavailable {
                name: name.clone(),
                cause: why.failure(),
            })
        };
        let (commit, status) = helper
            .inspect(|view| {
                if view.is_live() && view.reply_pending() {
                    return Err(AgentFailure::ReplyPending(name.clone()));
                }
                view.status_at()
                    .map(|(commit, status)| (commit, status.clone()))
                    .ok_or_else(|| AgentFailure::ReplyAbsent(name.clone()))
            })
            .map_err(unavailable)?
            .map_err(agent_failure)?;
        helper.run().certify(commit).map_err(unavailable)?;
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
