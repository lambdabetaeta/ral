//! The session head seeds the control state; every later control record steps it.

use super::{Control, Mail, Model, Record, Recorded, Refusal, Schedules};

#[derive(Debug, PartialEq)]
pub(crate) struct ControlState {
    mail: Mail,
    schedules: Schedules,
    model: Model,
}

impl ControlState {
    pub(super) fn open(head: &Recorded<Record>) -> Result<Self, Refusal> {
        let Record::Control(Control::SessionStarted(started)) = head.value() else {
            return Err(Refusal::Foreign {
                record: Box::new(head.value().clone()),
                reason: "the first record is not SessionStarted, so it is not a session's log"
                    .into(),
            });
        };
        Ok(Self {
            mail: Mail::new(started),
            schedules: Schedules::new(),
            model: Model::new(started.selected.clone()),
        })
    }

    // A refusal invalidates the state: earlier components may already have stepped.
    pub(super) fn step(&mut self, record: &Recorded<Record>) -> Result<(), Refusal> {
        let result = match record.value() {
            Record::Control(Control::SessionStarted(_)) => {
                Err("SessionStarted is only the head of a log".into())
            }
            Record::Control(control) => {
                let at = record.with_value(control);
                self.mail
                    .step(&at)
                    .and_then(|()| self.schedules.step(&at))
                    .and_then(|()| self.model.step(&at))
            }
            Record::Transcript(_) | Record::Display(_) | Record::Forensic(_) => Ok(()),
        };
        result.map_err(|reason| Refusal::Foreign {
            record: Box::new(record.value().clone()),
            reason,
        })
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

    #[cfg(test)]
    pub(crate) fn replay_for_test<'a>(
        records: impl IntoIterator<Item = &'a Recorded<Record>>,
    ) -> Self {
        let mut records = records.into_iter();
        let head = records.next().expect("the test log has a session head");
        let mut state = Self::open(head).expect("the test log starts with SessionStarted");
        for record in records {
            state
                .step(record)
                .expect("the test log has valid control records");
        }
        state
    }
}
