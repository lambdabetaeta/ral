//! Booked wakeups, independent of the timers made from them.

use super::{Control, Schedule};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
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
    pub(crate) fn bookings(&self) -> impl Iterator<Item = (&str, u64, &Schedule)> {
        self.0
            .iter()
            .map(|(label, (booking, schedule))| (label.as_str(), *booking, schedule))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn step(&mut self, line: u64, control: &Control) -> Result<(), String> {
        match control {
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
                    drop(self.0.insert(label.clone(), (line, schedule.clone())));
                }
            }
            Control::Unscheduled { label } => {
                drop(
                    self.0
                        .remove(label)
                        .ok_or_else(|| format!("no schedule bears label {label:?}"))?,
                );
            }
            Control::Fired {
                label,
                booking,
                next_unix_ms,
            } => {
                let Some((current, schedule)) = self.0.get_mut(label) else {
                    return Err(format!("no schedule bears label {label:?}"));
                };
                if current != booking {
                    return Err(format!(
                        "schedule {label:?} has booking {current}, not {booking}"
                    ));
                }
                if let Some(next) = next_unix_ms {
                    schedule.fires = schedule
                        .fires
                        .checked_add(1)
                        .ok_or_else(|| format!("schedule {label:?} has too many fires"))?;
                    schedule.next_unix_ms = *next;
                } else {
                    drop(self.0.remove(label));
                }
            }
            Control::SessionClosed if !self.is_empty() => {
                return Err("SessionClosed requires all scheduled wakeups retired".into());
            }
            Control::SessionStarted(_)
            | Control::SessionResumed { .. }
            | Control::SessionClosed
            | Control::Cleared
            | Control::Rebound
            | Control::Dismissed { .. }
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
