//! Routes a shell run's enquiries to its agent.

use crate::agent::Body;
use crate::agent::fleet::Fleet;
use crate::bus::{Actor, AgentIdentity, AgentLog, AgentMailbox};
use crate::enquiry::{AgentsRequest, Ask, ContextRequest, PinsRequest, Request, SchedulesRequest};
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
use ral_core::process::Scope;
use ral_core::shell::runtime::{SurfaceSink, no_enquiry_handler};
use std::{collections::HashSet, sync::Arc};

/// Who asks for agents, and until when.
#[derive(Clone, Copy)]
pub(crate) struct Asker<'a> {
    pub(crate) fleet: &'a Arc<Fleet>,
    pub(crate) actor: &'a Actor,
    /// The agent's own, which a worker has not.
    pub(crate) turn: Option<&'a Body>,
    pub(crate) within: &'a Scope,
}

/// Handles the enquiries of one shell run, and names who hears what it surfaces.
pub(crate) struct Dispatch<'a> {
    pub(crate) body: &'a mut Body,
    pub(crate) owner: &'a AgentMailbox,
    pub(crate) fleet: &'a Arc<Fleet>,
    /// Whether the provider's search is offered, asked before the run borrows the engine.
    search: bool,
    acts: Vec<agents::Act>,
    surface: SurfaceApplier,
}

impl<'a> Dispatch<'a> {
    pub(crate) fn new(
        body: &'a mut Body,
        owner: &'a AgentMailbox,
        fleet: &'a Arc<Fleet>,
        search: bool,
    ) -> Self {
        let surface = SurfaceApplier::new(body.log.emitter().clone());
        Self {
            body,
            owner,
            fleet,
            search,
            acts: Vec::new(),
            surface,
        }
    }

    pub(crate) fn finish(self) -> (Option<String>, HashSet<u64>) {
        (self.audit(), self.surface.finish())
    }

    /// Committed acts survive a failed dispatch, even when its bindings do not.
    fn audit(&self) -> Option<String> {
        if self.acts.is_empty() {
            return None;
        }
        let done = self
            .acts
            .iter()
            .map(|(act, subject, newborn)| act_line(*act, subject.as_deref(), *newborn))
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

    /// Commit `effect` with the act's row, count the act as done and certify it, before the
    /// script may act on the answer.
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
        sync_answer(&self.body.log)
    }
}

impl Host for Dispatch<'_> {
    fn listener(&self) -> SurfaceSink {
        self.surface.listener()
    }

    fn enquire(&mut self, req: FOValue, scope: &Scope) -> Result<FOValue, Error> {
        // What a `guard`'s release asks is over with the call.
        let scope = &scope.unshielded();
        let Allowed(request) = decode(&req, self.owner.who())?;
        if self.body.nudges.asking() && !matches!(request, Request::Context(_)) {
            return Err(failure(&ExarchFailure::Agent(AgentFailure::AtRest)));
        }
        match request {
            Request::Agents(AgentsRequest::Reply(value)) => self.agent_reply(value),
            request @ (Request::Agents(_) | Request::Board(_)) => {
                let by = Asker {
                    fleet: self.fleet,
                    actor: self.owner,
                    turn: Some(self.body),
                    within: scope,
                };
                let (answer, act) = answer(by, Allowed(request));
                self.acts.extend(act);
                answer
            }
            Request::Schedules(SchedulesRequest::List) => self.schedule_table(),
            Request::Schedules(SchedulesRequest::Add(add)) => self.schedule(add, scope),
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
            Request::McpList(address) => self.mcp_list(&address, scope),
            Request::McpCall(call) => self.mcp_call(&call, scope),
            Request::Config(asked) => self.propose(asked),
        }
    }
}

pub(crate) mod agents;
mod board;
mod config;
mod context;
mod give;
mod look;
mod mcp;
mod pins;
mod schedules;

/// Why `who` is refused `asked`, if it is; its prompt then does not name it.
pub(super) fn refusal(who: &AgentIdentity, asked: Ask) -> Option<AgentFailure> {
    match asked {
        Ask::Give | Ask::Config if !who.listens() => {
            who.parent().map(|_| AgentFailure::PersonsAgent)
        }
        // What strangers wrote reaches no other agent; a wakeup reaches only whoever booked it.
        Ask::Agents | Ask::Board | Ask::Pins | Ask::Give | Ask::Config => {
            who.listens().then_some(AgentFailure::Listener)
        }
        Ask::Schedules | Ask::Context | Ask::Look | Ask::McpList | Ask::McpCall => None,
    }
}

/// A request that [`refusal`] let pass: outside this module, only [`decode`] makes one.
pub(crate) struct Allowed(Request);

/// What the shell of `who` asks, if such an agent may.
pub(crate) fn decode(req: &FOValue, who: &AgentIdentity) -> Result<Allowed, Error> {
    let request = Request::decode(req).map_err(|cause| {
        Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
            kind: ProtocolData::Request,
            operation: "exarch enquiry".into(),
            cause,
        })))
    })?;
    match refusal(who, Ask::from(&request)) {
        Some(why) => Err(failure(&ExarchFailure::Agent(why))),
        None => Ok(Allowed(request)),
    }
}

/// Answer what a worker may ask too; the act is what stands, though the answer be an error.
pub(crate) fn answer(
    by: Asker<'_>,
    Allowed(asked): Allowed,
) -> (Result<FOValue, Error>, Option<agents::Act>) {
    match asked {
        Request::Agents(asked) => agents::answer(by, asked),
        Request::Board(asked) => board::answer(by, asked),
        _ => (Err(no_enquiry_handler()), None),
    }
}

/// Record a refusal's row; the act did not happen.
fn refuse(by: &Actor, act: EnquiryAction, subject: Option<&str>, error: Error) -> Error {
    let row = Dispatch::row(act, subject, Err(crate::failure::reason(&error)));
    by.side_row(row).err().map_or(error, |why| recording(&why))
}

fn sync_answer(log: &AgentLog) -> Result<(), Error> {
    log.emitter().certify().map_err(|why| recording(&why))
}

pub(crate) fn recording(why: &Unavailable) -> Error {
    failure(&ExarchFailure::Recording(why.failure()))
}

fn failure(cause: &ExarchFailure) -> Error {
    Error::new(Reason::host(cause))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
