//! The fold stepped on copies when a whole line is accepted.

#[cfg(test)]
use super::Recorded;
use super::{Cause, Control, Mail, Model, NonEmpty, PostId, Record, Schedules, Started, Status};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ControlState {
    mail: Mail,
    schedules: Schedules,
    model: Model,
}

impl ControlState {
    pub(super) fn open(started: &Started) -> Self {
        Self {
            mail: Mail::new(started.lineage),
            schedules: Schedules::new(),
            model: Model::new(started.selected.clone()),
        }
    }

    pub(super) fn step(&mut self, line: u64, control: &Control) -> Result<(), String> {
        if matches!(control, Control::SessionStarted(_)) {
            return Err("SessionStarted is only the head of an agent".into());
        }
        if matches!(control, Control::Scheduled { schedule, .. }
            if schedule.origin == super::ScheduleOrigin::ProviderReset && self.mail.parent().is_some())
        {
            return Err("only a human root can book a provider reset".into());
        }
        self.mail.step(line, control)?;
        self.schedules.step(line, control)?;
        self.model.step(control)
    }

    pub(crate) fn mail(&self) -> &Mail {
        &self.mail
    }

    pub(crate) fn schedules(&self) -> &Schedules {
        &self.schedules
    }

    pub(crate) fn model(&self) -> &Model {
        &self.model
    }

    pub(super) fn close_line(&self, why: Cause, taken: Option<PostId>) -> NonEmpty<Record> {
        let controls = taken
            .map(|id| Control::Taken {
                posts: NonEmpty::one(id),
            })
            .into_iter()
            .chain(self.stopped_job())
            .chain(self.mail.owes().then(|| Control::Status {
                status: Status::Failed(why),
            }))
            .chain(self.unschedule_all())
            .chain(Self::withdraw(
                self.mail
                    .pending()
                    .map(|(id, _)| id)
                    .filter(|id| Some(*id) != taken),
            ))
            .chain([Control::SessionClosed]);
        NonEmpty::collect(controls.map(Record::Control)).expect("a close contains SessionClosed")
    }

    pub(super) fn stopped_job(&self) -> Option<Control> {
        self.mail
            .job()
            .map(|job| Control::JobSettled { job, stopped: true })
    }

    pub(super) fn unschedule_all(&self) -> impl Iterator<Item = Control> {
        self.schedules
            .iter()
            .map(|(label, _)| Control::Unscheduled {
                label: label.into(),
            })
    }

    pub(super) fn withdraw(ids: impl IntoIterator<Item = PostId>) -> Option<Control> {
        NonEmpty::collect(ids).map(|posts| Control::Withdrawn { posts })
    }

    #[cfg(test)]
    pub(crate) fn replay_for_test<'a>(
        records: impl IntoIterator<Item = &'a Recorded<Record>>,
    ) -> Self {
        let mut controls = records
            .into_iter()
            .filter_map(|record| match record.value() {
                Record::Control(control) => Some(record.with_value(control)),
                Record::Transcript(_) | Record::Display(_) | Record::Forensic(_) => None,
            });
        let head = controls.next().expect("a test log has a session head");
        let Control::SessionStarted(started) = head.value() else {
            panic!("the test log starts with SessionStarted");
        };
        let mut state = Self::open(started);
        for control in controls {
            state
                .step(control.locus().seq().commit(), control.value())
                .expect("the test log has valid control records");
        }
        state
    }
}
