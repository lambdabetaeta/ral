//! Routes a shell run's enquiries to its agent.

use crate::agent::fleet::Fleet;
use crate::agent::loan::Loan;
use crate::agent::roster::listing;
use crate::agent::{AgentHandle, Body};
use crate::bus::Emitter;
use crate::enquiry::{
    Agents, Context, Hits, Indexed, Material, Pins, Request, Schedules, Survey, Transcript,
};
use crate::failure::ExarchFailure;
use crate::record::{AgentLog, Display, Forensic, NonEmpty, Record, Unavailable};
use crate::shell_eval::surface::SurfaceApplier;
use atomic_refcell::AtomicRefCell;
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};
use ral_core::process::Scope;
use ral_core::shell::runtime::no_enquiry_handler;
use std::sync::Arc;

/// Agent operations recorded in the transcript and audit.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum EnquiryAction {
    Spawn,
    Stop,
    Dismiss,
    Message,
    Schedule,
    Unschedule,
    Reply,
    ContextEvict,
    Pin,
    Unpin,
}

impl EnquiryAction {
    /// The name the rail draws in its verb column.
    pub(crate) fn verb(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Stop => "stop",
            Self::Dismiss => "dismiss",
            Self::Message => "message",
            Self::Schedule => "schedule",
            Self::Unschedule => "unschedule",
            Self::Reply => "reply",
            Self::ContextEvict => "evict",
            Self::Pin => "pin",
            Self::Unpin => "unpin",
        }
    }

    /// What the act did, past tense, for an audit read after the fact.
    fn done(self, subject: Option<&str>) -> String {
        let named = |what: &str| match subject {
            Some(s) => format!("{what} '{s}'"),
            None => what.to_string(),
        };
        match self {
            Self::Spawn => named("started agent"),
            Self::Stop => named("stopped agent"),
            Self::Dismiss => named("dismissed agent"),
            Self::Message => named("queued a message for agent"),
            Self::Schedule => named("armed the wakeup"),
            Self::Unschedule => named("removed the wakeup"),
            Self::Reply => "staged your reply".to_string(),
            Self::ContextEvict => named("evicted context"),
            Self::Pin => named("set pin"),
            Self::Unpin => named("cleared pin"),
        }
    }
}

/// Plain values fixed for one shell call.
pub(crate) struct Call {
    pub(crate) handle: AgentHandle,
    pub(crate) home: Scope,
    pub(crate) fleet: Arc<Fleet>,
    pub(crate) emit: Emitter,
    pub(crate) acts: AtomicRefCell<Vec<(EnquiryAction, Option<String>)>>,
}

impl Call {
    /// Committed acts survive a failed dispatch, even when its bindings do not.
    pub(crate) fn audit(&self) -> Option<String> {
        let acts = self.acts.borrow();
        if acts.is_empty() {
            return None;
        }
        let done = acts
            .iter()
            .map(|(act, subject)| act.done(subject.as_deref()))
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
    ) -> [Record; 2] {
        [
            Display::HarnessCall {
                verb: act.verb().to_string(),
                subject: subject.map(str::to_string),
                payload,
                failed,
            }
            .into(),
            Forensic::HarnessResult { text }.into(),
        ]
    }

    fn stood(&self, act: EnquiryAction, subject: Option<&str>) {
        self.acts
            .borrow_mut()
            .push((act, subject.map(str::to_string)));
    }

    /// Commit `effect` with the act's row, then count the act as done.
    fn stand(
        &self,
        log: &mut AgentLog,
        effect: Option<Record>,
        act: EnquiryAction,
        subject: Option<&str>,
        payload: String,
        text: String,
    ) -> Result<(), Error> {
        let [call, result] = Self::row(act, subject, payload, false, text);
        let line = match effect {
            Some(effect) => NonEmpty {
                first: effect,
                rest: vec![call, result],
            },
            None => NonEmpty {
                first: call,
                rest: vec![result],
            },
        };
        drop(log.record_line(line).map_err(|why| recording(&why))?);
        self.stood(act, subject);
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
        let [call, result] = Self::row(act, subject, payload, true, text);
        log.record_line(NonEmpty {
            first: call,
            rest: vec![result],
        })
        .map(drop)
        .map_err(|why| recording(&why))
    }
}

/// The loan is the only access to owner state; handling returns it.
pub(crate) struct AgentEnquiries {
    pub(crate) loan: Arc<Loan<Body>>,
    pub(crate) call: Call,
}

impl AgentEnquiries {
    /// Decode one enquiry and answer it. The decode is the vocabulary's, so
    /// an ill-shaped request is refused here in the words its builtin would use.
    ///
    /// # Errors
    /// The decoder's refusal, or the addressed handler's.
    pub(crate) fn handle(&self, req: &FOValue) -> Result<FOValue, Error> {
        drop(self.loan.get().ok_or_else(no_enquiry_handler)?);
        match Request::decode(req).map_err(|cause| {
            Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
                kind: ProtocolData::Request,
                operation: "exarch enquiry".into(),
                cause,
            })))
        })? {
            Request::Agents(Agents::List) => {
                Ok(listing(&self.call.handle, &self.call.fleet).encode())
            }
            Request::Agents(Agents::Start(start)) => self.launch(start),
            Request::Agents(Agents::Message(message)) => self.message(message),
            Request::Agents(Agents::Stop(name)) => self.agent_stop(&name),
            Request::Agents(Agents::Dismiss(name)) => self.agent_dismiss(&name),
            Request::Agents(Agents::Reply(value)) => self.agent_reply(value),
            Request::Agents(Agents::Read(name)) => self.agent_read(name),
            Request::Schedules(Schedules::List) => {
                self.require_schedule_grant("exarch-schedules `list")?;
                self.schedule_table()
            }
            Request::Schedules(Schedules::Add(add)) => self.schedule(add),
            Request::Schedules(Schedules::Remove(label)) => self.unschedule(&label),
            Request::Pins(Pins::Set(pin)) => self.apply_pin(pin.key, Some(pin.body)),
            Request::Pins(Pins::Clear(key)) => self.apply_pin(key, None),
            Request::Pins(Pins::Read(key)) => self.pin_read(&key),
            Request::Pins(Pins::List) => self.pin_list(),
            Request::Context(Context::Survey) => Ok(Survey::from(self.context_survey()?).encode()),
            Request::Context(Context::Evict(evict)) => self.context_evict(evict),
            Request::Transcript(Transcript::Index) => self.locate_then_read(
                None,
                |log| {
                    Ok(Vec::from_iter(
                        log.context()
                            .transcript_index()
                            .into_iter()
                            .map(Indexed::from),
                    ))
                },
                |index| Ok(index.encode()),
            ),
            Request::Transcript(Transcript::Read(read)) => self.locate_then_read(
                Some(context::TranscriptOp::Read),
                |log| log.context().locate_read(&read.turns),
                |read| {
                    read.turns()
                        .map(|turns| Vec::from_iter(turns.into_iter().map(Material::from)).encode())
                },
            ),
            Request::Transcript(Transcript::Grep(grep)) => self.locate_then_read(
                Some(context::TranscriptOp::Grep),
                |log| log.context().locate_grep(grep.turns.only()),
                |read| {
                    read.grep(&grep.pattern)
                        .map(|hits| Hits::from(hits).encode())
                },
            ),
        }
    }
}

/// Handles enquiries and renders surface events for a shell run.
pub(crate) struct RunHost {
    pub(crate) enquiries: AgentEnquiries,
    pub(crate) apply: SurfaceApplier,
}

impl Host for RunHost {
    fn surface(&self, val: &FOValue) {
        self.apply.surface(val);
    }

    fn enquire(&self, req: FOValue) -> Result<FOValue, Error> {
        self.enquiries.handle(&req)
    }
}

mod agents;
mod context;
mod pins;
mod schedules;

fn refuse(log: &mut AgentLog, act: EnquiryAction, subject: Option<&str>, error: Error) -> Error {
    let text = error.plain();
    Call::decline(log, act, subject, format!("refused: {text}"), text)
        .err()
        .unwrap_or(error)
}

fn sync_answer(log: &AgentLog) -> Result<(), Error> {
    log.record_emitter().sync().map_err(|why| recording(&why))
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
