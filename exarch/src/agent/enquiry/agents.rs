//! The agents family of the enquiries.

use crate::agent::Agent;
use crate::agent::build::Parent;
use crate::agent::roster::summary;
use crate::bus::{AgentMessage, Input, Refused};
use crate::enquiry::{Deposit, Message, Name, Selection, Spec, Start};
use crate::failure::{AgentFailure, ExarchFailure, HelperFailure};
use crate::provider::Provider;
use crate::record::{Born, ChildFailure, ChildStatus, Memory};
use crate::shell_eval;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{IoOperation, IoSubject};
use ral_core::protocol::{Marshalled, Origin};
use std::sync::Arc;

use super::{Dispatch, EnquiryAction, recording, refuse, sync_answer};

impl Dispatch<'_> {
    /// Child construction runs on the parent's thread.
    pub(super) fn launch(&mut self, Start { spec, parent }: Start) -> Result<FOValue, Error> {
        self.body
            .log
            .check_available()
            .map_err(|why| recording(&why))?;
        let child = self.birth_child(&spec, parent).map_err(|error| {
            refuse(
                &mut self.body.log,
                EnquiryAction::Spawn,
                Some(&spec.name.0),
                error,
            )
        })?;
        self.spawn_child(child, &spec.name.0, spec.prompt)
    }

    fn birth_child(&self, spec: &Spec, parent: Marshalled) -> Result<Agent, Error> {
        let Name(name) = &spec.name;
        if self.address.fuel() == 0 {
            return Err(agent_failure(AgentFailure::NoFuel));
        }
        let reserved = self
            .fleet
            .registry
            .name(name)
            .map_err(|why| agent_failure(why.failure()).with_context("exarch-agents `start"))?;
        let provider = self.child_provider(&spec.model)?;
        let inherited = (spec.memory == Memory::Mnemon).then(|| self.body.log.inherited_context());
        let child_engine = self
            .fleet
            .launch
            .location
            .make(Origin::Child(parent))
            .map_err(|unbooted| {
                Error::from(unbooted).with_context("`` exarch-agents `start `` refused")
            })?;
        Agent::born(
            self.fleet,
            Parent::Agent(self.address),
            reserved,
            child_engine,
            &self.fleet.launch.recipe().template,
            provider,
            inherited,
        )
        .map_err(|why| why.with_context("exarch-agents `start"))
    }

    /// The child's provider: the parent's own `Arc` for `Inherit`, else the
    /// one the human bound to the named role at launch.
    pub(super) fn child_provider(&self, model: &Selection) -> Result<Arc<Provider>, Error> {
        match model {
            Selection::Inherit => Ok(self.body.client.clone()),
            Selection::Role(name) => self
                .fleet
                .launch
                .policy
                .roles
                .get(name)
                .map_err(|why| agent_failure(why).with_context("exarch-agents `start")),
        }
    }

    fn spawn_child(&mut self, child: Agent, name: &str, prompt: String) -> Result<FOValue, Error> {
        let address = child.address().clone();
        let born = Born {
            log_dir: child.log_dir().clone(),
            name: name.to_string(),
            parent: Some(self.address.id()),
            resumed: None,
            reader: child.seam().reader(),
        };
        let task = Input::Task(AgentMessage {
            from: self.address.id(),
            from_name: self.address.name().to_owned(),
            text: prompt.clone(),
        });
        let act = EnquiryAction::Spawn;
        let subject = Some(name);
        match child.launch(born, Some(task)) {
            Ok(thread) => self.body.nursery.adopt(address, thread),
            Err(error) => {
                self.body.failures.extend(error.failures);
                let error = Error::io(
                    IoOperation::StartThread,
                    IoSubject::Thread(address.id().to_string()),
                    &error.cause,
                );
                Self::decline(&mut self.body.log, act, subject, prompt, error.plain())?;
                sync_answer(&self.body.log)?;
                return Err(error);
            }
        }
        self.record_cross_log(act, name, prompt, format!("started agent '{name}'"))?;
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
                target
                    .transact(|txn| {
                        if txn.stoppable(None) {
                            let text = format!(
                                "stopped agent '{name}': its current exchange is cancelled; \
                             its own helpers work on"
                            );
                            self.stand(None, act, subject, text.clone(), text)?;
                            txn.interrupt();
                            Ok(())
                        } else {
                            let text = format!("agent '{name}' is at rest");
                            Self::decline(&mut self.body.log, act, subject, text.clone(), text)
                        }
                    })
                    .map_err(|why| recording(&why))??;
            }
        }
        Ok(self.summary())
    }

    pub(super) fn agent_dismiss(&mut self, name: &str) -> Result<FOValue, Error> {
        let act = EnquiryAction::Dismiss;
        let Some(helper) = self.body.nursery.named(name) else {
            let error = agent_failure(AgentFailure::NotOwned(name.into()));
            return Err(refuse(&mut self.body.log, act, Some(name), error));
        };
        let id = helper.id();
        if !self.body.nursery.holds(id) {
            let text = format!("agent '{name}' had already ended");
            Self::decline(&mut self.body.log, act, Some(name), String::new(), text)?;
            return Ok(self.summary());
        }
        helper.end_life();
        let failures = self.body.nursery.join(id);
        self.body.failures.extend(failures);
        self.record_cross_log(
            act,
            name,
            String::new(),
            format!("agent '{name}' dismissed"),
        )?;
        Ok(self.summary())
    }

    pub(super) fn message(
        &mut self,
        Message { to: name, text }: Message,
    ) -> Result<FOValue, Error> {
        let act = EnquiryAction::Message;
        let refusal = match self.fleet.registry.resolve(&name) {
            None => AgentFailure::NoLiveAgent(name.clone()),
            Some(to) if to.id() == self.address.id() => AgentFailure::SelfMessage(name.clone()),
            Some(to) => match to.message(self.address, text.clone()) {
                Ok(()) => {
                    self.record_cross_log(
                        act,
                        &name,
                        text,
                        format!("sent message to agent '{name}'"),
                    )?;
                    return Ok(self.summary());
                }
                Err(Refused::Ended) => AgentFailure::Ended(name.clone()),
                Err(Refused::Unsynced(why)) => {
                    let error = agent_failure(AgentFailure::QueuedUnsynced {
                        name: name.clone(),
                        cause: why.failure(),
                    });
                    let text = error.plain();
                    self.record_cross_log(act, &name, text.clone(), text)?;
                    return Err(error);
                }
                Err(Refused::Resting) => {
                    let parent = to.parent().expect("a resting helper has a parent");
                    AgentFailure::Resting {
                        name: name.clone(),
                        parent: parent.name().to_owned(),
                    }
                }
            },
        };
        Err(refuse(
            &mut self.body.log,
            act,
            Some(&name),
            agent_failure(refusal),
        ))
    }

    fn record_cross_log(
        &mut self,
        act: EnquiryAction,
        name: &str,
        payload: String,
        text: String,
    ) -> Result<(), Error> {
        self.stand(None, act, Some(name), payload, text)?;
        sync_answer(&self.body.log)
    }

    /// The loop takes the staged reply after this batch returns.
    pub(super) fn agent_reply(&mut self, value: FOValue) -> Result<FOValue, Error> {
        let returns = self
            .address
            .inspect(|view| view.mail().returns())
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
        self.stand(None, act, None, payload, "staged your reply".into())?;
        self.body.reply = Some(value);
        Ok(self.summary())
    }

    pub(super) fn agent_read(&self, name: String) -> Result<FOValue, Error> {
        let content = match self.body.nursery.named(&name) {
            None => Err(agent_failure(AgentFailure::NotOwned(name.clone()))),
            Some(helper) => {
                let report = helper.inspect(|view| {
                    if view.is_live() && view.reply_pending() {
                        Err(AgentFailure::ReplyPending(name.clone()))
                    } else {
                        Ok(view.report().cloned())
                    }
                });
                match report {
                    Err(why) => Err(agent_failure(AgentFailure::ReplyUnavailable {
                        name: name.clone(),
                        cause: why.failure(),
                    })),
                    Ok(Err(pending)) => Err(agent_failure(pending)),
                    Ok(Ok(report)) => match report {
                        Some(ChildStatus::Replied(reply)) => Ok(reply),
                        Some(ChildStatus::Failed(failure)) => Err(reply_failure(&name, failure)),
                        Some(ChildStatus::Stopped) => {
                            Err(agent_failure(AgentFailure::ReplyStopped(name.clone())))
                        }
                        None => Err(agent_failure(AgentFailure::ReplyAbsent(name.clone()))),
                    },
                }
            }
        };
        content.map(|reply| Deposit { name, reply }.encode())
    }
}

fn agent_failure(cause: AgentFailure) -> Error {
    super::failure(&ExarchFailure::Agent(cause))
}

fn reply_failure(name: &str, failure: ChildFailure) -> Error {
    let cause = match failure {
        ChildFailure::Refused(wire) => return wire.into_error(),
        ChildFailure::Cause(cause) => cause,
        ChildFailure::Panicked(_) => HelperFailure::Panicked,
    };
    agent_failure(AgentFailure::ReplyFailed {
        name: name.into(),
        cause: Box::new(cause),
    })
}
