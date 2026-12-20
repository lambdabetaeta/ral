//! The schedules family of the enquiries.

use crate::enquiry::Add;
use crate::failure::{ExarchFailure, ScheduleFailure};
use crate::record::{ScheduleOrigin, Schedules, Unavailable};
use crate::schedule::{RESUME_LABEL, ScheduleInfo, Trigger};
use jiff::Timestamp;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;

use super::{Dispatch, EnquiryAction, refuse, sync_answer};

impl Dispatch<'_> {
    /// The self-wakeup guard the whole schedule family runs first. It is
    /// handed the tag the model typed, so the refusal names that and not a
    /// vocabulary the model was never taught.
    pub(super) fn require_schedule_grant(&self, verb: &str) -> Result<(), Error> {
        if self.fleet.launch.policy.allow_schedule {
            return Ok(());
        }
        Err(failure(ScheduleFailure::NoGrant(verb.into())))
    }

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
        let act = EnquiryAction::Schedule;
        let subject = Some(label.as_str());
        self.require_schedule_grant("exarch-schedules `add")
            .map_err(|error| refuse(&mut self.body.log, act, subject, error))?;
        if label == RESUME_LABEL {
            let error = failure(ScheduleFailure::Reserved(label.clone()));
            return Err(refuse(&mut self.body.log, act, subject, error));
        }
        let trigger = Trigger::from(trigger);
        let described = trigger.describe();
        let row = Self::row(
            act,
            subject,
            described.clone(),
            false,
            format!("scheduled '{label}'"),
        );
        let result = self
            .address
            .transact(|txn| {
                self.body
                    .schedules
                    .schedule(
                        txn,
                        trigger,
                        prompt,
                        label.clone(),
                        ScheduleOrigin::Agent,
                        row.into(),
                    )
                    .map(|()| live_table(txn.schedules()))
            })
            .map_err(|why| recording_failed(subject, Some(&described), &why))?;
        match result {
            Ok(table) => {
                self.stood(act, subject);
                sync_answer(&self.body.log)?;
                Ok(table)
            }
            Err(cause @ ScheduleFailure::Recording { .. }) => Err(failure(cause)),
            Err(cause) => Err(refuse(&mut self.body.log, act, subject, failure(cause))),
        }
    }

    /// A snapshot of this agent's live wakeups — every `` `exarch-schedules ``
    /// tag's answer.
    pub(super) fn schedule_table(&self) -> Result<FOValue, Error> {
        self.address
            .inspect(|view| live_table(view.schedules()))
            .map_err(|why| recording_failed(None, None, &why))
    }

    /// An absent label answers the table without committing an `Unscheduled`.
    pub(super) fn unschedule(&mut self, label: &str) -> Result<FOValue, Error> {
        let act = EnquiryAction::Unschedule;
        let subject = Some(label);
        self.require_schedule_grant("exarch-schedules `remove")
            .map_err(|error| refuse(&mut self.body.log, act, subject, error))?;
        let result = self
            .address
            .try_transact(|txn| {
                let removed = match txn.schedules().get(label).map(|schedule| schedule.origin) {
                    Some(ScheduleOrigin::ProviderReset) => {
                        return Ok(Err(ScheduleFailure::Reserved(label.into())));
                    }
                    Some(ScheduleOrigin::Agent) => {
                        let row = Self::row(
                            act,
                            subject,
                            String::new(),
                            false,
                            format!("unscheduled '{label}'"),
                        );
                        self.body.schedules.unschedule(txn, label, row.into())?
                    }
                    None => false,
                };
                Ok(Ok((removed, live_table(txn.schedules()))))
            })
            .map_err(|why| recording_failed(subject, None, &why))?;
        let (removed, table) =
            result.map_err(|cause| refuse(&mut self.body.log, act, subject, failure(cause)))?;
        if removed {
            self.stood(act, subject);
            sync_answer(&self.body.log)?;
        } else {
            Self::decline(
                &mut self.body.log,
                act,
                subject,
                "no live schedule by that label".into(),
                format!("no live schedule labelled '{label}'"),
            )?;
        }
        Ok(table)
    }
}

fn live_table(schedules: &Schedules) -> FOValue {
    let now = Timestamp::now();
    schedules
        .iter()
        .map(|(label, schedule)| ScheduleInfo::of(label, schedule, now))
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
