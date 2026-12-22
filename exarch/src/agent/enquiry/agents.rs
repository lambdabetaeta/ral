//! The agents family of the enquiries.

use crate::agent::roster::summary;
use crate::agent::spawn::{self, BirthError};
use crate::bus::{AgentAddress, DismissError, Refused, StopAttempt};
use crate::enquiry::{Deposit, Message, Start};
use crate::failure::{AgentFailure, ExarchFailure};
use crate::record::{Cause, Status, act_line};
use crate::shell_eval;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;

use super::{Dispatch, EnquiryAction, recording, refuse};

impl Dispatch<'_> {
    pub(super) fn launch(&mut self, start: Start) -> Result<FOValue, Error> {
        let name = start.spec.name.0.clone();
        let payload = start.spec.prompt.clone();
        let act = EnquiryAction::Spawn;
        let subject = Some(name.as_str());
        match spawn::helper(self.fleet, self.address, self.body, start, |id| {
            Self::row(
                act,
                subject,
                payload,
                false,
                act_line(act, subject, Some(id), false),
            )
            .into_iter()
            .collect()
        }) {
            Ok(child) => self.stood(act, subject, Some(child.id())),
            Err(BirthError::Refused(why)) => {
                let why = why.with_context("exarch-agents `start");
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
        summary(self.address, self.fleet).encode()
    }

    pub(super) fn agent_stop(&mut self, name: &str) -> Result<FOValue, Error> {
        let act = EnquiryAction::Stop;
        let subject = Some(name);
        match self.fleet.registry.resolve(name) {
            None => {
                Self::decline(
                    &mut self.body.log,
                    act,
                    subject,
                    "no live agent by that name".into(),
                    format!("no live agent named '{name}'"),
                )?;
            }
            Some(found) => {
                let target = self.address.descendant(&found).ok_or_else(|| {
                    let error = agent_failure(AgentFailure::NotDescendant(name.into()));
                    refuse(&mut self.body.log, act, subject, error)
                })?;
                let text = |attempt| match attempt {
                    StopAttempt::Stopped => format!(
                        "stopped agent '{name}': its current exchange is cancelled; \
                         its own helpers work on"
                    ),
                    StopAttempt::AtRest => format!("agent '{name}' is at rest"),
                    StopAttempt::Ended => format!("agent '{name}' had already ended"),
                };
                let attempt = self
                    .address
                    .stop_descendant(&target, |attempt| {
                        let text = text(attempt);
                        let failed = attempt != StopAttempt::Stopped;
                        Self::row(act, subject, text.clone(), failed, text)
                            .into_iter()
                            .collect()
                    })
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
        let rows = |committed| {
            let text = if committed {
                act_line(act, subject, None, false)
            } else {
                format!("agent '{name}' had already ended")
            };
            Self::row(act, subject, String::new(), !committed, text)
        };
        match spawn::dismiss(self.fleet, self.address, self.body, &helper, rows) {
            Ok(true) => self.stood(act, subject, None),
            Ok(false) => {}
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
        let Some(to) = self.fleet.registry.resolve(&name) else {
            let why = agent_failure(AgentFailure::NoLiveAgent(name.clone()));
            return Err(refuse(&mut self.body.log, act, subject, why));
        };
        let payload = text.clone();
        let outcome = self.address.message(&to, &text, |posted| {
            let text = if posted {
                act_line(act, subject, None, false)
            } else {
                format!("message to agent '{name}' was refused; nothing was queued")
            };
            Self::row(act, subject, payload, !posted, text)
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
        let returns = self
            .address
            .inspect(|view| self.address.parent().is_some() || view.mail().answering())
            .map_err(|why| recording(&why))?;
        let act = EnquiryAction::Reply;
        if !returns {
            let error = agent_failure(AgentFailure::NoReturnRecipient);
            return Err(refuse(&mut self.body.log, act, None, error));
        }
        let display = shell_eval::ral_value_to_text(&value).unwrap_or_default();
        let payload = if display.is_empty() {
            "(empty reply)".into()
        } else {
            display
        };
        self.stand(None, act, None, payload, act_line(act, None, None, false))?;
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
        helper.ensure_synced(commit).map_err(unavailable)?;
        match status {
            Status::Replied(reply) => Ok(Deposit { name, reply }.encode()),
            Status::Stopped => Err(agent_failure(AgentFailure::ReplyStopped(name))),
            Status::Failed(Cause::Refused(wire)) => Err(wire.into_error()),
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
                .name()
                .to_owned(),
        },
    })
}

fn agent_failure(cause: AgentFailure) -> Error {
    super::failure(&ExarchFailure::Agent(cause))
}
