//! Booked wakeups, independent of the timers made from them.

use super::{LocalControl, Schedule};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Schedules(BTreeMap<String, (u64, Schedule)>);

impl Schedules {
    pub(super) fn new() -> Self {
        Self(BTreeMap::new())
    }
    pub fn get(&self, label: &str) -> Option<&Schedule> {
        self.0.get(label).map(|(_, schedule)| schedule)
    }
    /// What `booking` of `label` stands at, while it is the current one.
    pub fn booking(&self, label: &str, booking: u64) -> Option<&Schedule> {
        let current = self.0.get(label).filter(|(booked, _)| *booked == booking);
        current.map(|(_, schedule)| schedule)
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

    pub(super) fn step_local(&mut self, line: u64, control: &LocalControl) -> Result<(), String> {
        match control {
            LocalControl::Scheduled { label, schedule } => {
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
            LocalControl::Unscheduled { label } => {
                drop(
                    self.0
                        .remove(label)
                        .ok_or_else(|| format!("no schedule bears label {label:?}"))?,
                );
            }
            LocalControl::JobOpened
            | LocalControl::JobSettled { .. }
            | LocalControl::Posted(_)
            | LocalControl::Taken { .. }
            | LocalControl::Withdrawn { .. }
            | LocalControl::ModelChanged { .. }
            | LocalControl::Pinned { .. }
            | LocalControl::Proposed(_)
            | LocalControl::Briefed(_)
            | LocalControl::WindowNarrowed { .. }
            | LocalControl::EngineMade(_)
            | LocalControl::Sandboxed(_)
            | LocalControl::Asked { .. } => {}
        }
        Ok(())
    }

    /// Move `label`'s booking to `next`, or consume it when there is none.
    pub(super) fn fire(&mut self, label: &str, next_unix_ms: Option<u64>) -> Result<(), String> {
        let Some((_, schedule)) = self.0.get_mut(label) else {
            return Err(format!("no schedule bears label {label:?}"));
        };
        if let Some(next) = next_unix_ms {
            schedule.fires = schedule
                .fires
                .checked_add(1)
                .ok_or_else(|| format!("schedule {label:?} has too many fires"))?;
            schedule.next_unix_ms = next;
        } else {
            drop(self.0.remove(label));
        }
        Ok(())
    }

    /// Fire `label`'s booking at `now`, which has heard all events before `cursor`.
    pub(super) fn heard(&mut self, label: &str, cursor: &str, now: u64) -> Result<(), String> {
        let booked = self.0.get_mut(label);
        let event = booked.and_then(|(_, schedule)| schedule.event.as_mut());
        let event = event.ok_or_else(|| format!("no schedule {label:?} listens"))?;
        event.cursor = cursor.into();
        let next = now.saturating_add(event.every_ms);
        self.fire(label, Some(next))
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}
