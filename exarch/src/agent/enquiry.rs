//! Routes a shell run's enquiries to its agent.

use crate::agent::Body;
use crate::agent::fleet::Fleet;
use crate::agent::roster::listing;
use crate::bus::AgentAddress;
use crate::enquiry::{
    Agents, Context, Hits, Indexed, Material, Pins, Request, Schedules, Transcript,
};
use crate::failure::ExarchFailure;
use crate::record::{AgentLog, Display, Forensic, NonEmpty, Record, Unavailable};
use crate::shell_eval::surface::SurfaceApplier;
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};
use std::{collections::HashSet, sync::Arc};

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

/// Handles enquiries and renders surface events for one shell run.
pub(crate) struct Dispatch<'a> {
    pub(crate) body: &'a mut Body,
    pub(crate) address: &'a AgentAddress,
    pub(crate) fleet: &'a Arc<Fleet>,
    acts: Vec<(EnquiryAction, Option<String>)>,
    surface: SurfaceApplier,
}

impl<'a> Dispatch<'a> {
    pub(crate) fn new(
        body: &'a mut Body,
        address: &'a AgentAddress,
        fleet: &'a Arc<Fleet>,
    ) -> Self {
        let surface = SurfaceApplier::new(body.log.seam().clone());
        Self {
            body,
            address,
            fleet,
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

    fn stood(&mut self, act: EnquiryAction, subject: Option<&str>) {
        self.acts.push((act, subject.map(str::to_string)));
    }

    /// Commit `effect` with the act's row, then count the act as done.
    fn stand(
        &mut self,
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
        drop(
            self.body
                .log
                .record_line(line)
                .map_err(|why| recording(&why))?,
        );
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

impl Host for Dispatch<'_> {
    fn surface(&mut self, val: &FOValue) {
        self.surface.surface(val);
    }

    fn enquire(&mut self, req: FOValue) -> Result<FOValue, Error> {
        match Request::decode(&req).map_err(|cause| {
            Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
                kind: ProtocolData::Request,
                operation: "exarch enquiry".into(),
                cause,
            })))
        })? {
            Request::Agents(Agents::List) => Ok(listing(self.address, self.fleet).encode()),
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
            Request::Pins(Pins::Read(key)) => Ok(self.pin_read(&key)),
            Request::Pins(Pins::List) => Ok(self.pin_list()),
            Request::Context(Context::Survey) => Ok(self.context_survey()),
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

mod agents;
mod context;
mod pins;
mod schedules;

fn refuse(log: &mut AgentLog, act: EnquiryAction, subject: Option<&str>, error: Error) -> Error {
    let text = error.plain();
    Dispatch::decline(log, act, subject, format!("refused: {text}"), text)
        .err()
        .unwrap_or(error)
}

fn sync_answer(log: &AgentLog) -> Result<(), Error> {
    log.seam().sync().map_err(|why| recording(&why))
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
