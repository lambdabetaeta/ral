//! The schedules family of the enquiries.

use crate::enquiry::Add;
use crate::failure::{ExarchFailure, ScheduleFailure};
use crate::record::{ScheduleOrigin, Schedules, Unavailable};
use crate::schedule::{RESUME_LABEL, ScheduleInfo, Trigger};
use jiff::Timestamp;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::process::Scope;

use super::{Dispatch, EnquiryAction, refuse, sync_answer};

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
        within: &Scope,
    ) -> Result<FOValue, Error> {
        let trigger = Trigger::from(trigger);
        let act = EnquiryAction::Schedule;
        let subject = Some(label.as_str());
        if label == RESUME_LABEL {
            let error = failure(ScheduleFailure::Reserved(label.clone()));
            return Err(refuse(&mut self.body.log, act, subject, error));
        }
        let row = Self::row(act, subject, Ok(trigger.describe()));
        let result = self.body.schedules.schedule(
            (self.owner, within),
            trigger,
            prompt,
            label.clone(),
            ScheduleOrigin::Agent,
            vec![row],
        );
        match result {
            Ok(_) => {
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
