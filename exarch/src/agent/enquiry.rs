//! Routes a shell run's enquiries to its agent.

use crate::agent::Body;
use crate::agent::fleet::Fleet;
use crate::agent::roster::listing;
use crate::bus::{AgentLog, AgentMailbox};
use crate::enquiry::{Agents, Context, Pins, Request, Schedules};
use crate::failure::{AgentFailure, ExarchFailure};
use crate::record::{
    AgentId, Authored, Display, EnquiryAction, Forensic, NonEmpty, Presentation, Unavailable,
    act_line,
};
use crate::shell_eval::surface::SurfaceApplier;
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};
use ral_core::process::Scope;
use std::{collections::HashSet, sync::Arc};

/// Handles enquiries and renders surface events for one shell run.
pub(crate) struct Dispatch<'a> {
    pub(crate) body: &'a mut Body,
    pub(crate) owner: &'a AgentMailbox,
    pub(crate) fleet: &'a Arc<Fleet>,
    exchange: &'a Scope,
    acts: Vec<(EnquiryAction, Option<String>, Option<AgentId>)>,
    surface: SurfaceApplier,
}

impl<'a> Dispatch<'a> {
    pub(crate) fn new(
        body: &'a mut Body,
        owner: &'a AgentMailbox,
        fleet: &'a Arc<Fleet>,
        exchange: &'a Scope,
    ) -> Self {
        let surface = SurfaceApplier::new(body.log.seam().clone());
        Self {
            body,
            owner,
            fleet,
            exchange,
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

    fn row(
        act: EnquiryAction,
        subject: Option<&str>,
        payload: String,
        failed: bool,
        text: String,
    ) -> NonEmpty<Presentation> {
        NonEmpty {
            first: Display::HarnessCall {
                verb: act,
                subject: subject.map(str::to_string),
                payload,
                failed,
            }
            .into(),
            rest: vec![Forensic::HarnessResult { text }.into()],
        }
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
        payload: String,
        text: String,
    ) -> Result<(), Error> {
        let rows = Self::row(act, subject, payload, false, text).map(Authored::Present);
        let line = match effect {
            Some(first) => NonEmpty {
                first,
                rest: rows.into_iter().collect(),
            },
            None => rows,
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
        payload: String,
        text: String,
    ) -> Result<(), Error> {
        log.record_line(Self::row(act, subject, payload, true, text).map(Authored::Present))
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
        match request {
            Request::Agents(Agents::List) => Ok(listing(self.owner.address(), self.fleet).encode()),
            Request::Agents(Agents::Start(start)) => self.launch(start),
            Request::Agents(Agents::Message(message)) => self.message(message),
            Request::Agents(Agents::Stop(name)) => self.agent_stop(&name),
            Request::Agents(Agents::Dismiss(name)) => self.agent_dismiss(&name),
            Request::Agents(Agents::Reply(value)) => self.agent_reply(value),
            Request::Agents(Agents::Read(name)) => self.agent_read(name),
            Request::Schedules(Schedules::List) => self.schedule_table(),
            Request::Schedules(Schedules::Add(add)) => self.schedule(add),
            Request::Schedules(Schedules::Remove(label)) => self.unschedule(&label),
            Request::Pins(Pins::Set(pin)) => self.apply_pin(&pin.key, Some(pin.body)),
            Request::Pins(Pins::Clear(key)) => self.apply_pin(&key, None),
            Request::Pins(Pins::Read(key)) => self.pin_read(&key),
            Request::Pins(Pins::List) => self.pin_list(),
            Request::Context(Context::List) => Ok(self.context_list()),
            Request::Context(Context::Open(of)) => self.context_open(of),
            Request::Context(Context::Read(of)) => self.context_read(of),
            Request::Context(Context::Grep(grep)) => self.context_grep(&grep),
            Request::Context(Context::Gist(gists)) => self.context_gist(gists.0),
            Request::Look(look) => self.look(look),
        }
    }
}

mod agents;
mod context;
mod look;
mod pins;
mod schedules;

fn refuse(log: &mut AgentLog, act: EnquiryAction, subject: Option<&str>, error: Error) -> Error {
    let text = error.plain();
    Dispatch::decline(log, act, subject, format!("refused: {text}"), text)
        .err()
        .unwrap_or(error)
}

fn sync_answer(log: &AgentLog) -> Result<(), Error> {
    log.seam().certify().map_err(|why| recording(&why))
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
