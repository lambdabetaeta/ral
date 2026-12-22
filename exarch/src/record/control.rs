//! One agent's folds, stepped on copies when a line is applied.

use super::{AgentId, LocalControl, Mail, Model, ScheduleOrigin, Schedules, Selected};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ControlState {
    pub(super) mail: Mail,
    pub(super) schedules: Schedules,
    model: Model,
}

impl ControlState {
    pub(super) fn open(selected: Selected) -> Self {
        Self {
            mail: Mail::new(),
            schedules: Schedules::new(),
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

    pub(crate) fn model(&self) -> &Model {
        &self.model
    }

    /// `emit`'s agent's state, as replaying its run's lines gives it. The run
    /// may hold no opening, whose transcript a replay does not rebuild.
    #[cfg(test)]
    pub(crate) fn replay_for_test(emit: &super::Emitter) -> Self {
        emit.replayed_for_test()
    }
}
