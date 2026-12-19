//! The agents family of the enquiries.

use crate::agent::build::Parent;
use crate::agent::roster::summary;
use crate::agent::{Agent, Body};
use crate::bus::{AgentMessage, Input, Refused};
use crate::enquiry::{Deposit, Message, Name, Selection, Spec, Start};
use crate::failure::{AgentFailure, ExarchFailure, HelperFailure};
use crate::provider::Provider;
use crate::record::{AgentLog, Born, ChildFailure, ChildStatus, Memory};
use crate::shell_eval;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{IoOperation, IoSubject};
use ral_core::protocol::{Marshalled, Origin};
use ral_core::shell::runtime::no_enquiry_handler;
use std::sync::Arc;

use super::{AgentEnquiries, Call, EnquiryAction, record_row, recording, refuse, sync_answer};

impl AgentEnquiries {
    /// Child construction runs on the parent's thread.
    pub(super) fn launch(&self, Start { spec, parent }: Start) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        body.log.check_available().map_err(|why| recording(&why))?;
        let child = self.birth_child(&body, &spec, parent).map_err(|error| {
            refuse(
                &mut body.log,
                EnquiryAction::Spawn,
                Some(&spec.name.0),
                error,
            )
        })?;
        self.spawn_child(&mut body, child, &spec.name.0, spec.prompt)
    }

    fn birth_child(&self, body: &Body, spec: &Spec, parent: Marshalled) -> Result<Agent, Error> {
        let call = &self.call;
        let Name(name) = &spec.name;
        if call.handle.0.fuel == 0 {
            return Err(agent_failure(AgentFailure::NoFuel));
        }
        let reserved = call
            .fleet
            .registry
            .name(name)
            .map_err(|why| agent_failure(why.failure()).with_context("exarch-agents `start"))?;
        let provider = self.child_provider(body, &spec.model)?;
        let inherited = (spec.memory == Memory::Mnemon).then(|| body.log.inherited_context());
        let child_engine = call
            .fleet
            .launch
            .location
            .make(Origin::Child(parent))
            .map_err(|unbooted| {
                Error::from(unbooted).with_context("`` exarch-agents `start `` refused")
            })?;
        Agent::born(
            &call.fleet,
            Parent::Agent(&call.handle, call.home.child()),
            reserved,
            child_engine,
            &call.fleet.launch.recipe().template,
            provider,
            inherited,
        )
        .map_err(|why| why.with_context("exarch-agents `start"))
    }

    /// The child's provider: the parent's own `Arc` for `Inherit`, else the
    /// one the human bound to the named role at launch.
    pub(super) fn child_provider(
        &self,
        body: &Body,
        model: &Selection,
    ) -> Result<Arc<Provider>, Error> {
        let s = &self.call;
        match model {
            Selection::Inherit => Ok(body.client.clone()),
            Selection::Role(name) => s
                .fleet
                .launch
                .roles
                .get(name)
                .map_err(|why| agent_failure(why).with_context("exarch-agents `start")),
        }
    }

    fn spawn_child(
        &self,
        body: &mut Body,
        child: Agent,
        name: &str,
        prompt: String,
    ) -> Result<FOValue, Error> {
        let call = &self.call;
        let handle = child.handle();
        let born = Born {
            log_dir: child.log_dir().clone(),
            name: name.to_string(),
            parent: Some(call.handle.id()),
            resumed: None,
            reader: child.recorder().reader(),
        };
        let task = Input::Task(AgentMessage {
            from: call.handle.id(),
            from_name: call.handle.0.name.clone(),
            text: prompt.clone(),
        });
        let act = EnquiryAction::Spawn;
        let subject = Some(name);
        match child.launch(born, Some(task), &call.emit) {
            Ok(thread) => body.nursery.adopt(handle, thread),
            Err(error) => {
                body.failures.extend(error.failures);
                let error = Error::io(
                    IoOperation::StartThread,
                    IoSubject::Thread(handle.id().to_string()),
                    &error.cause,
                );
                let text = error.plain();
                record_row(&mut body.log, Call::row(act, subject, prompt, true, text))
                    .map_err(|why| recording(&why))?;
                sync_answer(&body.log)?;
                return Err(error);
            }
        }
        self.record_cross_log(
            &mut body.log,
            act,
            name,
            prompt,
            format!("started agent '{name}'"),
        )?;
        Ok(self.summary())
    }

    fn summary(&self) -> FOValue {
        summary(&self.call.handle, &self.call.fleet).encode()
    }

    pub(super) fn agent_stop(&self, name: &str) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let call = &self.call;
        let act = EnquiryAction::Stop;
        let subject = Some(name);
        match call.fleet.registry.resolve(name) {
            None => {
                let row = Call::row(
                    act,
                    subject,
                    "no live agent by that name".into(),
                    true,
                    format!("no live agent named '{name}'"),
                );
                record_row(&mut body.log, row).map_err(|why| recording(&why))?;
            }
            Some(found) => {
                let target = call.handle.descendant(&found).ok_or_else(|| {
                    let error = agent_failure(AgentFailure::NotDescendant(name.into()));
                    refuse(&mut body.log, act, subject, error)
                })?;
                let stopped = target
                    .0
                    .address
                    .try_transact(|txn| {
                        let stopped = txn.stoppable(None);
                        let text = if stopped {
                            format!(
                                "stopped agent '{name}': its current exchange is cancelled; \
                             its own helpers work on"
                            )
                        } else {
                            format!("agent '{name}' is at rest")
                        };
                        let row = Call::row(act, subject, text.clone(), !stopped, text);
                        record_row(&mut body.log, row)?;
                        if stopped {
                            txn.interrupt();
                        }
                        Ok(stopped)
                    })
                    .map_err(|why| recording(&why))?;
                if stopped {
                    call.stood(act, subject);
                }
            }
        }
        Ok(self.summary())
    }

    pub(super) fn agent_dismiss(&self, name: &str) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let act = EnquiryAction::Dismiss;
        let helper = body.nursery.named(name).cloned().ok_or_else(|| {
            let error = agent_failure(AgentFailure::NotOwned(name.into()));
            refuse(&mut body.log, act, Some(name), error)
        })?;
        if !body.nursery.holds(helper.id()) {
            let text = format!("agent '{name}' had already ended");
            let row = Call::row(act, Some(name), String::new(), true, text);
            record_row(&mut body.log, row).map_err(|why| recording(&why))?;
            return Ok(self.summary());
        }
        helper.end();
        let failures = body.nursery.join(helper.id());
        body.failures.extend(failures);
        self.record_cross_log(
            &mut body.log,
            act,
            name,
            String::new(),
            format!("agent '{name}' dismissed"),
        )?;
        Ok(self.summary())
    }

    pub(super) fn message(&self, Message { to: name, text }: Message) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let call = &self.call;
        let act = EnquiryAction::Message;
        let refusal = match call.fleet.registry.resolve(&name) {
            None => AgentFailure::NoLiveAgent(name.clone()),
            Some(to) if to.id() == call.handle.id() => AgentFailure::SelfMessage(name.clone()),
            Some(to) => match to.message(&call.handle, text.clone()) {
                Ok(()) => {
                    self.record_cross_log(
                        &mut body.log,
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
                    self.record_cross_log(&mut body.log, act, &name, text.clone(), text)?;
                    return Err(error);
                }
                Err(Refused::Resting) => {
                    let parent = to.parent().expect("a resting helper has a parent");
                    AgentFailure::Resting {
                        name: name.clone(),
                        parent: parent.0.name.clone(),
                    }
                }
            },
        };
        Err(refuse(
            &mut body.log,
            act,
            Some(&name),
            agent_failure(refusal),
        ))
    }

    fn record_cross_log(
        &self,
        log: &mut AgentLog,
        act: EnquiryAction,
        name: &str,
        payload: String,
        text: String,
    ) -> Result<(), Error> {
        let subject = Some(name);
        record_row(log, Call::row(act, subject, payload, false, text))
            .map_err(|why| recording(&why))?;
        self.call.stood(act, subject);
        sync_answer(log)
    }

    /// The loop takes the staged reply after this batch returns.
    pub(super) fn agent_reply(&self, value: FOValue) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let s = &self.call;
        let returns = s
            .handle
            .0
            .address
            .transact(|txn| txn.mail().returns())
            .map_err(|why| recording(&why))?;
        let act = EnquiryAction::Reply;
        if !returns {
            let error = agent_failure(AgentFailure::NoReturnRecipient);
            return Err(refuse(&mut body.log, act, None, error));
        }
        let display = shell_eval::ral_value_to_text(&value).unwrap_or_default();
        let payload = if display.is_empty() {
            "(empty reply)".into()
        } else {
            display
        };
        let row = Call::row(act, None, payload, false, "staged your reply".into());
        record_row(&mut body.log, row).map_err(|why| recording(&why))?;
        body.reply = Some(value);
        s.stood(act, None);
        Ok(self.summary())
    }

    pub(super) fn agent_read(&self, name: String) -> Result<FOValue, Error> {
        let body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let content = match body.nursery.named(&name) {
            None => Err(agent_failure(AgentFailure::NotOwned(name.clone()))),
            Some(helper) => {
                let live = helper.is_live();
                match helper.status() {
                    Err(why) => Err(agent_failure(AgentFailure::ReplyUnavailable {
                        name: name.clone(),
                        cause: why.failure(),
                    })),
                    Ok(status) if live && status.reply_pending() => {
                        Err(agent_failure(AgentFailure::ReplyPending(name.clone())))
                    }
                    Ok(status) => match status.report {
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
        ChildFailure::Refused(wire) => return wire.to_error(),
        ChildFailure::Cause(cause) => cause,
        ChildFailure::Panicked(_) => HelperFailure::Panicked,
    };
    agent_failure(AgentFailure::ReplyFailed {
        name: name.into(),
        cause: Box::new(cause),
    })
}
