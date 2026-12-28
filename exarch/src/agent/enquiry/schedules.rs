//! The schedules family of the enquiries.

use crate::agent::listen::listen;
use crate::agent::spawn;
use crate::enquiry::{Add, Watch};
use crate::failure::{AgentFailure, DecodeRefusal, ExarchFailure, ScheduleFailure};
use crate::mcp::Server;
use crate::record::{Listening, ScheduleOrigin, Schedules, Unavailable};
use crate::schedule::{RESUME_LABEL, ScheduleInfo, Trigger, parse_duration};
use jiff::Timestamp;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::protocol::RecordedGrants;
use std::sync::Arc;
use std::time::Duration;

use super::{Dispatch, EnquiryAction, recording, refuse, sync_answer};

impl Dispatch<'_> {
    /// `` `add `` — arm a self-wakeup through
    /// [`ScheduleRegistry::schedule`](crate::schedule::ScheduleRegistry::schedule).
    /// The answer is the table it now appears in; its `next-s` column already
    /// says everything a receipt could.
    pub(super) fn schedule(
        &mut self,
        Add {
            trigger,
            label,
            prompt,
        }: Add,
    ) -> Result<FOValue, Error> {
        self.book(Ok(trigger.into()), prompt, &label)
    }

    /// What `` `listen `` books. The server gives the cursor, so what it refuses is told at once;
    /// so is a name that no birth could take now.
    pub(super) fn watch(&self, on: &Watch, grants: RecordedGrants) -> Result<Trigger, Error> {
        if self.owner.address().who().fuel == 0 {
            let why = ExarchFailure::Agent(AgentFailure::NoFuel);
            return Err(super::failure(&why));
        }
        let last = self.body.nursery.named(&on.name.0);
        // An agent that events woke gives way at the next waking.
        if !last.is_some_and(|last| last.who().woken() && last.is_live()) {
            (self.fleet.log.allows(&on.name.0))
                .map_err(|why| recording(&why))?
                .map_err(|why| super::failure(&ExarchFailure::Agent(why)))?;
        }
        let every = parse_duration(&on.every)
            .map_err(|why| Error::new(Reason::host(&DecodeRefusal::Duration(why))))?
            .clamp(Duration::from_mins(1), Duration::from_hours(365 * 24));
        let selected = spawn::chosen(self.fleet, self.body, &on.model)?;
        let token = &self.fleet.launch.policy.mcp_token;
        let polled = Server::at(&on.server, token, self.exchange, self.until)
            .and_then(|server| server.poll(&on.event, &on.arguments, None))
            .map_err(|why| super::failure(&ExarchFailure::Mcp(why)))?;
        Ok(Trigger::Event(Box::new(Listening {
            server: on.server.clone(),
            event: on.event.clone(),
            arguments: on.arguments.clone(),
            cursor: polled.cursor,
            every_ms: u64::try_from(every.as_millis()).unwrap_or(u64::MAX),
            grants,
            selected: selected.selected().clone(),
        })))
    }

    /// Book `trigger` under `label`, and answer with the table it now appears in.
    pub(super) fn book(
        &mut self,
        trigger: Result<Trigger, Error>,
        prompt: String,
        label: &str,
    ) -> Result<FOValue, Error> {
        let act = EnquiryAction::Schedule;
        let subject = Some(label);
        let trigger = trigger.map_err(|why| refuse(&mut self.body.log, act, subject, why))?;
        if label == RESUME_LABEL {
            let error = failure(ScheduleFailure::Reserved(label.into()));
            return Err(refuse(&mut self.body.log, act, subject, error));
        }
        let row = Self::row(act, subject, Ok(trigger.describe()));
        let listens = matches!(trigger, Trigger::Event(_));
        let result = self.body.schedules.schedule(
            self.owner,
            trigger,
            prompt,
            label.into(),
            ScheduleOrigin::Agent,
            vec![row],
        );
        match result {
            Ok(booking) => {
                if listens {
                    let token = Arc::clone(&self.fleet.launch.policy.mcp_token);
                    listen(self.owner.address(), label.into(), booking, token, true);
                }
                self.stood(act, subject, None);
                sync_answer(&self.body.log)?;
                self.schedule_table()
            }
            Err(cause @ ScheduleFailure::Recording { .. }) => Err(failure(cause)),
            Err(cause) => Err(refuse(&mut self.body.log, act, subject, failure(cause))),
        }
    }

    /// A snapshot of this agent's live wakeups — every `` `exarch-schedules ``
    /// tag's answer.
    pub(super) fn schedule_table(&self) -> Result<FOValue, Error> {
        self.owner
            .address()
            .inspect(|view| live_table(view.schedules()))
            .map_err(|why| recording_failed(None, None, &why))
    }

    /// An absent label answers the table without committing an `Unscheduled`.
    pub(super) fn unschedule(&mut self, label: &str) -> Result<FOValue, Error> {
        let act = EnquiryAction::Unschedule;
        let subject = Some(label);
        let reset = self
            .owner
            .address()
            .inspect(|view| {
                view.schedules()
                    .get(label)
                    .is_some_and(|schedule| schedule.origin == ScheduleOrigin::ProviderReset)
            })
            .map_err(|why| recording_failed(subject, None, &why))?;
        if reset {
            return Err(refuse(
                &mut self.body.log,
                act,
                subject,
                failure(ScheduleFailure::Reserved(label.into())),
            ));
        }
        let row = Self::row(act, subject, Ok(String::new()));
        let removed = self
            .body
            .schedules
            .unschedule(self.owner, label, vec![row])
            .map_err(|why| recording_failed(subject, None, &why))?;
        if removed {
            self.stood(act, subject, None);
            sync_answer(&self.body.log)?;
        } else {
            let why = "no live schedule by that label".into();
            Self::decline(&mut self.body.log, act, subject, why)?;
        }
        self.schedule_table()
    }
}

fn live_table(schedules: &Schedules) -> FOValue {
    let now = Timestamp::now();
    let mut rows: Vec<_> = schedules.bookings().collect();
    rows.sort_by_key(|&(_, booked, _)| booked);
    rows.into_iter()
        .map(|(label, _, schedule)| ScheduleInfo::of(label, schedule, now))
        .collect::<Vec<_>>()
        .encode()
}

fn failure(cause: ScheduleFailure) -> Error {
    super::failure(&ExarchFailure::Schedule(cause))
}

fn recording_failed(label: Option<&str>, trigger: Option<&str>, why: &Unavailable) -> Error {
    failure(ScheduleFailure::Recording {
        label: label.map(str::to_owned),
        trigger: trigger.map(str::to_owned),
        cause: why.failure(),
    })
}
