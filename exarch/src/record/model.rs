//! The model in force and its own learned context limit.

use super::{Control, LocalControl, Selected};

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    selected: Selected,
    narrowed: Option<u64>,
}

impl Model {
    pub(super) fn new(selected: Selected) -> Self {
        Self {
            selected,
            narrowed: None,
        }
    }
    pub fn selected(&self) -> &Selected {
        &self.selected
    }
    pub fn name(&self) -> &str {
        &self.selected.model
    }
    pub fn window(&self) -> Option<u64> {
        match (self.selected.context_window, self.narrowed) {
            (Some(listed), Some(narrowed)) => Some(listed.min(narrowed)),
            (listed, narrowed) => listed.or(narrowed),
        }
    }

    /// `model` is the model in force, and `limit` tightens what is known of its window.
    pub(crate) fn narrows(&self, model: &str, limit: u64) -> bool {
        model == self.name() && self.window().is_none_or(|window| limit < window)
    }

    fn change(&mut self, selected: &Selected) {
        *self = Self::new(selected.clone());
    }

    fn narrow(&mut self, model: &str, context_window: u64) -> Result<(), String> {
        if !self.narrows(model, context_window) {
            return Err(format!(
                "WindowNarrowed names {model:?} with limit {context_window}, but the model in force is {:?} with window {:?}; the limit must narrow that model",
                self.name(),
                self.window()
            ));
        }
        self.narrowed = Some(context_window);
        Ok(())
    }

    /// Follow the model through a reader's rows.
    pub(super) fn step(&mut self, control: &Control) -> Result<(), String> {
        match control {
            Control::ModelChanged { selected } => self.change(selected),
            Control::WindowNarrowed {
                model,
                context_window,
            } => self.narrow(model, *context_window)?,
            Control::SessionStarted { .. }
            | Control::SessionResumed { .. }
            | Control::SessionClosed
            | Control::Cleared
            | Control::Rebound
            | Control::JobOpened
            | Control::JobSettled { .. }
            | Control::Status { .. }
            | Control::Posted(_)
            | Control::Taken { .. }
            | Control::Withdrawn { .. }
            | Control::Scheduled { .. }
            | Control::Pinned { .. }
            | Control::Briefed { .. }
            | Control::Unscheduled { .. }
            | Control::EngineMade(_)
            | Control::Sandboxed(_)
            | Control::Asked { .. } => {}
        }
        Ok(())
    }

    pub(super) fn step_local(&mut self, control: &LocalControl) -> Result<(), String> {
        match control {
            LocalControl::ModelChanged { selected } => self.change(selected),
            LocalControl::WindowNarrowed {
                model,
                context_window,
            } => self.narrow(model, *context_window)?,
            LocalControl::JobOpened
            | LocalControl::JobSettled { .. }
            | LocalControl::Posted(_)
            | LocalControl::Taken { .. }
            | LocalControl::Withdrawn { .. }
            | LocalControl::Scheduled { .. }
            | LocalControl::Pinned { .. }
            | LocalControl::Briefed(_)
            | LocalControl::Unscheduled { .. }
            | LocalControl::EngineMade(_)
            | LocalControl::Sandboxed(_)
            | LocalControl::Asked { .. } => {}
        }
        Ok(())
    }
}
