//! One agent's folds, stepped on copies when a line is applied.

use super::{AgentId, LocalControl, Mail, Model, ScheduleOrigin, Schedules, Selected};
use crate::card::Card;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The cards an agent has pinned, by slot, shared so that a step copies none.
pub(crate) type Pins = BTreeMap<String, Arc<Card>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ControlState {
    pub(super) mail: Mail,
    pub(super) schedules: Schedules,
    pub(super) pins: Pins,
    brief: Option<Arc<str>>,
    model: Model,
}

impl ControlState {
    pub(super) fn open(selected: Selected) -> Self {
        Self {
            mail: Mail::new(),
            schedules: Schedules::new(),
            pins: Pins::new(),
            brief: None,
            model: Model::new(selected),
        }
    }

    pub(super) fn step_local(
        &mut self,
        line: u64,
        parent: Option<AgentId>,
        control: &LocalControl,
    ) -> Result<(), String> {
        if matches!(control, LocalControl::Scheduled { schedule, .. }
            if schedule.origin == ScheduleOrigin::ProviderReset && parent.is_some())
        {
            return Err("only a human root can book a provider reset".into());
        }
        if let LocalControl::Pinned { key, card } = control {
            match card {
                Some(card) => drop(self.pins.insert(key.clone(), Arc::new(card.clone()))),
                None => drop(self.pins.remove(key)),
            }
        }
        if let LocalControl::Briefed(told) = control {
            self.brief = Some(told.brief.as_str().into());
        }
        self.mail.step_local(line, parent, control)?;
        self.schedules.step_local(line, control)?;
        self.model.step_local(control)
    }

    pub(crate) fn mail(&self) -> &Mail {
        &self.mail
    }

    pub(crate) fn schedules(&self) -> &Schedules {
        &self.schedules
    }

    pub(crate) fn pins(&self) -> &Pins {
        &self.pins
    }

    pub(crate) fn brief(&self) -> Option<&Arc<str>> {
        self.brief.as_ref()
    }

    pub(crate) fn model(&self) -> &Model {
        &self.model
    }
}
