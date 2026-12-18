//! Admission owns the meaning of inputs, including quiet and stale ones.

use crate::agent::{Agent, EngineState};
use crate::bus::{Input, notice, surface_notice};
use crate::record::{Display, Voice};
use crate::shell_eval::surface;
use ral_core::shell::runtime::DoneEvent;

/// A user message to commit; `continues` names the prompt a nudge extends.
pub(crate) struct Prompt {
    pub(crate) text: String,
    pub(crate) voice: Voice,
    pub(crate) preface: Option<String>,
    pub(crate) continues: Option<u64>,
}

#[cfg(test)]
impl Prompt {
    pub(crate) fn human(text: String) -> Self {
        Self {
            text,
            voice: Voice::Human,
            preface: None,
            continues: None,
        }
    }
}

impl Agent {
    pub(super) fn gone(&mut self, id: crate::record::AgentId) {
        let failures = self.body.nursery.join(id);
        self.body.failures.extend(failures);
    }

    pub(super) fn admit(&self, input: Input) -> Option<Prompt> {
        let (text, voice, preface) = match input {
            Input::Human { text, preface } => (text, Voice::Human, preface),
            Input::Task(message) => (message.text, Voice::Peer, None),
            Input::Message(message) => (message.render(), Voice::Peer, None),
            Input::Child {
                id,
                name,
                status,
                elapsed,
            } => {
                if !self.body.nursery.holds(id) {
                    return None;
                }
                let settled = status.settlement();
                self.recorder().emit_or_end(Display::SubagentDone {
                    name: name.to_string(),
                    outcome: settled.clone(),
                    elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                });
                (notice(&name, &settled, elapsed), Voice::Harness, None)
            }
            Input::Wakeup { text, .. } => (text, Voice::Wakeup, None),
            Input::Surface { generation, values } => {
                let engine = match &self.state {
                    EngineState::Live {
                        engine,
                        generation: live,
                    } if *live == generation => engine,
                    _ => return None,
                };
                let done = values.iter().rev().find_map(DoneEvent::from_surface);
                let announced = done.as_ref().is_none_or(|done| {
                    engine
                        .read(|transport| transport.workers())
                        .is_ok_and(|rows| done.unclaimed_in(&rows))
                });
                let values = if announced {
                    values
                } else {
                    values
                        .into_iter()
                        .filter(|v| DoneEvent::from_surface(v).is_none())
                        .collect()
                };
                surface::replay(&self.recorder(), &values);
                if !announced {
                    return None;
                }
                (surface_notice(&values), Voice::Harness, None)
            }
        };
        Some(Prompt {
            text,
            voice,
            preface,
            continues: None,
        })
    }
}

#[cfg(test)]
mod tests;
