//! The schedules family of the enquiries.

use crate::bus::Txn;
use crate::enquiry::Add;
use crate::failure::{ExarchFailure, ScheduleFailure};
use crate::record::{ScheduleOrigin, Unavailable};
use crate::schedule::{RESUME_LABEL, ScheduleInfo, Trigger};
use jiff::Timestamp;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::shell::runtime::no_enquiry_handler;

use super::{AgentEnquiries, Call, EnquiryAction, record_row, refuse, sync_answer};

impl AgentEnquiries {
    /// The self-wakeup guard the whole schedule family runs first. It is
    /// handed the tag the model typed, so the refusal names that and not a
    /// vocabulary the model was never taught.
    pub(super) fn require_schedule_grant(&self, verb: &str) -> Result<(), Error> {
        if self.call.fleet.launch.allow_schedule {
            return Ok(());
        }
        Err(failure(ScheduleFailure::NoGrant(verb.into())))
    }

    /// `` `add `` — arm a self-wakeup through
    /// [`ScheduleRegistry::schedule`](crate::schedule::ScheduleRegistry::schedule).
    /// The answer is the table it now appears in; its `next-s` column already
    /// says everything a receipt could.
    pub(super) fn schedule(
        &self,
        Add {
            trigger,
            label,
            prompt,
        }: Add,
    ) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let act = EnquiryAction::Schedule;
        let subject = Some(label.as_str());
        self.require_schedule_grant("exarch-schedules `add")
            .map_err(|error| refuse(&mut body.log, act, subject, error))?;
        if label == RESUME_LABEL {
            let error =
                failure(ScheduleFailure::Reserved(label.clone())).with_hint("choose another label");
            return Err(refuse(&mut body.log, act, subject, error));
        }
        let trigger = Trigger::from(trigger);
        let described = trigger.describe();
        let row = Call::row(
            act,
            subject,
            described.clone(),
            false,
            format!("scheduled '{label}'"),
        );
        let result = self
            .call
            .handle
            .0
            .address
            .transact(|txn| {
                body.schedules
                    .schedule(
                        txn,
                        trigger,
                        prompt,
                        label.clone(),
                        ScheduleOrigin::Agent,
                        row.into(),
                    )
                    .map(|()| live_table(txn))
            })
            .map_err(|why| failure(recording(subject, Some(&described), &why)))?;
        match result {
            Ok(table) => {
                self.call.stood(act, subject);
                sync_answer(&body.log)?;
                Ok(table)
            }
            Err(cause @ ScheduleFailure::Recording { .. }) => Err(failure(cause)),
            Err(cause) => Err(refuse(&mut body.log, act, subject, failure(cause))),
        }
    }

    /// A snapshot of this agent's live wakeups — every `` `exarch-schedules ``
    /// tag's answer.
    pub(super) fn schedule_table(&self) -> Result<FOValue, Error> {
        let _body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        self.call
            .handle
            .0
            .address
            .transact(live_table)
            .map_err(|why| failure(recording(None, None, &why)))
    }

    /// An absent label answers the table without committing an `Unscheduled`.
    pub(super) fn unschedule(&self, label: &str) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let act = EnquiryAction::Unschedule;
        let subject = Some(label);
        self.require_schedule_grant("exarch-schedules `remove")
            .map_err(|error| refuse(&mut body.log, act, subject, error))?;
        let result = self
            .call
            .handle
            .0
            .address
            .try_transact(|txn| {
                let removed = match txn.schedules().get(label).map(|schedule| schedule.origin) {
                    Some(ScheduleOrigin::ProviderReset) => {
                        return Ok(Err(ScheduleFailure::Reserved(label.into())));
                    }
                    Some(ScheduleOrigin::Agent) => {
                        let row = Call::row(
                            act,
                            subject,
                            String::new(),
                            false,
                            format!("unscheduled '{label}'"),
                        );
                        body.schedules.unschedule(txn, label, row.into())?
                    }
                    None => false,
                };
                Ok(Ok((removed, live_table(txn))))
            })
            .map_err(|why| failure(recording(subject, None, &why)))?;
        let (removed, table) = result.map_err(|cause| {
            let error = failure(cause).with_hint("it retires itself when it fires");
            refuse(&mut body.log, act, subject, error)
        })?;
        if removed {
            self.call.stood(act, subject);
            sync_answer(&body.log)?;
        } else {
            let row = Call::row(
                act,
                subject,
                "no live schedule by that label".into(),
                true,
                format!("no live schedule labelled '{label}'"),
            );
            record_row(&mut body.log, row).map_err(|why| super::recording(&why))?;
        }
        Ok(table)
    }
}

fn live_table(txn: &mut Txn<'_>) -> FOValue {
    let now = Timestamp::now();
    txn.schedules()
        .iter()
        .map(|(label, schedule)| ScheduleInfo::of(label, schedule, now))
        .collect::<Vec<_>>()
        .encode()
}

fn failure(cause: ScheduleFailure) -> Error {
    super::failure(&ExarchFailure::Schedule(cause))
}

fn recording(label: Option<&str>, trigger: Option<&str>, why: &Unavailable) -> ScheduleFailure {
    ScheduleFailure::Recording {
        label: label.map(str::to_owned),
        trigger: trigger.map(str::to_owned),
        cause: why.failure(),
    }
}
