//! The schedules family of the enquiries.

use crate::enquiry::Add;
use crate::failure::{ExarchFailure, ScheduleFailure};
use crate::record::{Schedule, ScheduleOrigin, Schedules};
use crate::schedule::{RESUME_LABEL, ScheduleInfo, unix_ms};
use jiff::Timestamp;
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum, UnsignedInt};
use ral_core::error::Error;
use ral_core::process::Scope;
use std::time::Duration;

use super::{Dispatch, EnquiryAction, recording, refuse, sync_answer};

impl Dispatch<'_> {
    /// `` `add `` — book a self-wakeup.
    /// The answer is the table it now appears in; its `next-s` column already
    /// says everything a receipt could.
    pub(super) fn schedule(
        &mut self,
        Add {
            trigger,
            label,
            prompt,
        }: Add,
        within: &Scope,
    ) -> Result<FOValue, Error> {
        let act = EnquiryAction::Schedule;
        let subject = Some(label.as_str());
        if label == RESUME_LABEL {
            let error = failure(ScheduleFailure::Reserved(label.clone()));
            return Err(refuse(self.owner, act, subject, error));
        }
        let described = trigger.describe();
        let row = Self::row(act, subject, Ok(described.clone()));
        let booked = match trigger.next_after(Timestamp::now()) {
            None => Err(ScheduleFailure::NoFutureOccurrence(described)),
            Some(next) => {
                let schedule = Schedule {
                    prompt,
                    trigger: described,
                    cron: trigger.cron().cloned(),
                    next_unix_ms: unix_ms(next),
                    fires: 0,
                    origin: ScheduleOrigin::Agent,
                };
                (self.owner.schedule(&label, schedule, vec![row], within))
                    .map_err(|why| recording(&why))?
            }
        };
        booked.map_err(|cause| refuse(self.owner, act, subject, failure(cause)))?;
        self.stood(act, subject, None);
        sync_answer(&self.body.log)?;
        self.schedule_table()
    }

    /// A snapshot of this agent's live wakeups — every `` `exarch-schedules ``
    /// tag's answer.
    pub(super) fn schedule_table(&self) -> Result<FOValue, Error> {
        self.owner
            .address()
            .inspect(|view| live_table(view.schedules()))
            .map_err(|why| recording(&why))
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
            .map_err(|why| recording(&why))?;
        if reset {
            let error = failure(ScheduleFailure::Reserved(label.into()));
            return Err(refuse(self.owner, act, subject, error));
        }
        let row = Self::row(act, subject, Ok(String::new()));
        let removed = self
            .owner
            .unschedule(label, vec![row])
            .map_err(|why| recording(&why))?;
        if removed {
            self.stood(act, subject, None);
            sync_answer(&self.body.log)?;
        } else {
            let why = Err("no live schedule by that label".into());
            let row = Self::row(act, subject, why);
            self.owner.side_row(row).map_err(|why| recording(&why))?;
        }
        self.schedule_table()
    }
}

fn live_table(schedules: &Schedules) -> FOValue {
    let now = unix_ms(Timestamp::now());
    let mut rows: Vec<_> = schedules.bookings().collect();
    rows.sort_by_key(|&(_, booked, _)| booked);
    rows.into_iter()
        .map(|(label, _, schedule)| ScheduleInfo {
            label: label.into(),
            trigger: schedule.trigger.clone(),
            next_s: UnsignedInt(
                Duration::from_millis(schedule.next_unix_ms.saturating_sub(now)).as_secs(),
            ),
            fires: UnsignedInt(schedule.fires),
        })
        .collect::<Vec<_>>()
        .encode()
}

fn failure(cause: ScheduleFailure) -> Error {
    super::failure(&ExarchFailure::Schedule(cause))
}
