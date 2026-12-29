//! Routes a shell run's enquiries to its agent.

use crate::agent::Body;
use crate::agent::fleet::Fleet;
use crate::agent::roster::listing;
use crate::bus::{AgentLog, AgentMailbox};
use crate::enquiry::{AgentsRequest, ContextRequest, PinsRequest, Request, SchedulesRequest};
use crate::failure::{AgentFailure, ExarchFailure};
use crate::record::{
    AgentId, Authored, EnquiryAction, NonEmpty, SideRow, Unavailable, ViewEvent, act_line,
};
use crate::shell_eval::surface::SurfaceApplier;
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};
use ral_core::process::{Scope, ScopeNode};
use std::{collections::HashSet, sync::Arc, time::Duration};

/// Handles enquiries and renders surface events for one shell run.
pub(crate) struct Dispatch<'a> {
    pub(crate) body: &'a mut Body,
    pub(crate) owner: &'a AgentMailbox,
    pub(crate) fleet: &'a Arc<Fleet>,
    /// The scope of the shell call: the exchange's, timed out with the call.
    call: ScopeNode,
    acts: Vec<(EnquiryAction, Option<String>, Option<AgentId>)>,
    surface: SurfaceApplier,
}

impl<'a> Dispatch<'a> {
    pub(crate) fn new(
        body: &'a mut Body,
        owner: &'a AgentMailbox,
        fleet: &'a Arc<Fleet>,
        exchange: &Scope,
        limit: Duration,
    ) -> Self {
        let surface = SurfaceApplier::new(body.log.emitter().clone());
        Self {
            body,
            owner,
            fleet,
            call: exchange.child_for(limit),
            acts: Vec::new(),
            surface,
        }
    }

    pub(crate) fn finish(self) -> (Option<String>, HashSet<u64>) {
        (self.audit(), self.surface.into_births())
    }

    /// Committed acts survive a failed dispatch, even when its bindings do not.
    fn audit(&self) -> Option<String> {
        if self.acts.is_empty() {
            return None;
        }
        let done = self
            .acts
            .iter()
            .map(|(act, subject, newborn)| act_line(*act, subject.as_deref(), *newborn, false))
            .collect::<Vec<_>>()
            .join("; ");
        Some(format!(
            "audit: this call had already {done}; that work stands; do not repeat it.\n"
        ))
    }

    fn row(act: EnquiryAction, subject: Option<&str>, outcome: Result<String, String>) -> SideRow {
        ViewEvent::HarnessCall {
            verb: act,
            subject: subject.map(str::to_string),
            outcome,
        }
        .into()
    }

    fn stood(&mut self, act: EnquiryAction, subject: Option<&str>, newborn: Option<AgentId>) {
        self.acts.push((act, subject.map(str::to_string), newborn));
    }

    /// Commit `effect` with the act's row, then count the act as done.
    fn stand(
        &mut self,
        effect: Option<Authored>,
        act: EnquiryAction,
        subject: Option<&str>,
        said: String,
    ) -> Result<(), Error> {
        let row = Authored::Side(Self::row(act, subject, Ok(said)));
        let line = match effect {
            Some(first) => NonEmpty {
                first,
                rest: vec![row],
            },
            None => NonEmpty::one(row),
        };
        drop(
            self.body
                .log
                .record_line(line)
                .map_err(|why| recording(&why))?,
        );
        self.stood(act, subject, None);
        Ok(())
    }

    /// Record a refusal's row; the act did not happen.
    fn decline(
        log: &mut AgentLog,
        act: EnquiryAction,
        subject: Option<&str>,
        reason: String,
    ) -> Result<(), Error> {
        let row = Authored::Side(Self::row(act, subject, Err(reason)));
        log.record_line(NonEmpty::one(row))
            .map(drop)
            .map_err(|why| recording(&why))
    }
}

impl Host for Dispatch<'_> {
    fn surface(&mut self, val: &FOValue) {
        self.surface.surface(val);
    }

    fn enquire(&mut self, req: FOValue) -> Result<FOValue, Error> {
        let request = Request::decode(&req).map_err(|cause| {
            Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
                kind: ProtocolData::Request,
                operation: "exarch enquiry".into(),
                cause,
            })))
        })?;
        if self.body.nudges.asking() && !matches!(request, Request::Context(_)) {
            return Err(failure(&ExarchFailure::Agent(AgentFailure::AtRest)));
        }
        // What strangers wrote may look and call, and reply: nothing that reaches another agent.
        if self.owner.address().who().woken()
            && !matches!(
                request,
                Request::McpList(_)
                    | Request::McpCall(_)
                    | Request::Look(_)
                    | Request::Context(_)
                    | Request::Agents(AgentsRequest::Reply(_))
            )
        {
            return Err(failure(&ExarchFailure::Agent(AgentFailure::Woken)));
        }
        match request {
            Request::Agents(AgentsRequest::List) => {
                Ok(listing(self.owner.address(), self.fleet).encode())
            }
            Request::Agents(AgentsRequest::Start(start)) => self.launch(start),
            Request::Agents(AgentsRequest::Listen((on, grants))) => {
                let trigger = self.watch(&on, grants);
                let trigger = trigger.map_err(|why| why.with_context("exarch-agents `listen"));
                self.book(trigger, on.prompt, &on.name.0)
            }
            Request::Agents(AgentsRequest::Message(message)) => self.message(message),
            Request::Agents(AgentsRequest::Stop(name)) => self.agent_stop(&name),
            Request::Agents(AgentsRequest::Dismiss(name)) => self.agent_dismiss(&name),
            Request::Agents(AgentsRequest::Reply(value)) => self.agent_reply(value),
            Request::Agents(AgentsRequest::Read(name)) => self.agent_read(name),
            Request::Schedules(SchedulesRequest::List) => self.schedule_table(),
            Request::Schedules(SchedulesRequest::Add(add)) => self.schedule(add),
            Request::Schedules(SchedulesRequest::Remove(label)) => self.unschedule(&label),
            Request::Pins(PinsRequest::Set(pin)) => self.apply_pin(&pin.key, Some(pin.body)),
            Request::Pins(PinsRequest::Clear(key)) => self.apply_pin(&key, None),
            Request::Pins(PinsRequest::Read(key)) => self.pin_read(&key),
            Request::Pins(PinsRequest::List) => self.pin_list(),
            Request::Context(ContextRequest::List) => Ok(self.context_list()),
            Request::Context(ContextRequest::Open(of)) => self.context_open(of),
            Request::Context(ContextRequest::Read(of)) => self.context_read(of),
            Request::Context(ContextRequest::Grep(grep)) => self.context_grep(&grep),
            Request::Context(ContextRequest::Gist(gists)) => self.context_gist(gists.0),
            Request::Look(look) => self.look(look),
            Request::Give(give) => self.give(give),
            Request::McpList(address) => self.mcp_list(&address),
            Request::McpCall(call) => self.mcp_call(&call),
            Request::Config(asked) => self.propose(asked),
        }
    }
}

mod agents;
mod config;
mod context;
mod give;
mod look;
mod mcp;
mod pins;
mod schedules;

fn refuse(log: &mut AgentLog, act: EnquiryAction, subject: Option<&str>, error: Error) -> Error {
    Dispatch::decline(log, act, subject, crate::failure::reason(&error))
        .err()
        .unwrap_or(error)
}

fn sync_answer(log: &AgentLog) -> Result<(), Error> {
    log.emitter().certify().map_err(|why| recording(&why))
}

fn recording(why: &Unavailable) -> Error {
    failure(&ExarchFailure::Recording(why.failure()))
}

fn failure(cause: &ExarchFailure) -> Error {
    Error::new(Reason::host(cause))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
