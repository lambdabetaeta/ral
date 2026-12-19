//! Booked wakeups, independent of the timers made from them.

use super::{Control, Recorded, Schedule};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Schedules(BTreeMap<String, (u64, Schedule)>);

impl Schedules {
    pub(super) fn new() -> Self {
        Self(BTreeMap::new())
    }
    pub fn get(&self, label: &str) -> Option<&Schedule> {
        self.0.get(label).map(|(_, schedule)| schedule)
    }
    /// The commit that opened the current booking under `label`.
    pub fn booked(&self, label: &str) -> Option<u64> {
        self.0.get(label).map(|(booked, _)| *booked)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Schedule)> {
        self.0
            .iter()
            .map(|(label, (_, schedule))| (label.as_str(), schedule))
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn step(&mut self, record: &Recorded<&Control>) -> Result<(), String> {
        match record.value() {
            Control::Scheduled { label, schedule } => {
                if let Some((_, current)) = self.0.get_mut(label) {
                    if current.origin != schedule.origin {
                        return Err(format!(
                            "schedule {label:?} cannot change origin from {:?} to {:?} while booked",
                            current.origin, schedule.origin
                        ));
                    }
                    *current = schedule.clone();
                } else {
                    if schedule.fires != 0 {
                        return Err(format!(
                            "new schedule {label:?} must start with zero fires, not {}",
                            schedule.fires
                        ));
                    }
                    drop(self.0.insert(
                        label.clone(),
                        (record.locus().seq().commit(), schedule.clone()),
                    ));
                }
            }
            Control::Unscheduled { label } => {
                drop(
                    self.0
                        .remove(label)
                        .ok_or_else(|| format!("no schedule bears label {label:?}"))?,
                );
            }
            Control::SessionStarted(_)
            | Control::SessionResumed { .. }
            | Control::JobOpened
            | Control::JobSettled { .. }
            | Control::Status { .. }
            | Control::Posted(_)
            | Control::Taken { .. }
            | Control::Withdrawn { .. }
            | Control::ModelChanged { .. }
            | Control::WindowNarrowed { .. } => {}
        }
        Ok(())
    }
}
