//! Admitting a lent input before committing what it becomes.

use crate::agent::nursery::Nursery;
use crate::agent::{Body, EngineState};
use crate::bus::{Input, surface_notice};
use crate::record::{
    AgentId, Authored, Display, LocalTranscript, NonEmpty, PostId, SeedKind, Voice, notice,
};
use crate::shell_eval::surface::completion_display;

pub(crate) struct Prompt {
    pub(crate) text: String,
    pub(crate) voice: Voice,
    pub(crate) preface: Option<String>,
}

#[cfg(test)]
impl Prompt {
    pub(crate) fn human(text: String) -> Self {
        Self {
            text,
            voice: Voice::Human,
            preface: None,
        }
    }
}

pub(super) fn join(body: &mut Body, id: AgentId) {
    body.failures.extend(body.nursery.join(id));
}

fn vet(state: &EngineState, input: &Input) -> bool {
    let Input::Surface { done: Some(done) } = input else {
        return true;
    };
    matches!(state, EngineState::Live { engine } if engine
        .read(|transport| transport.workers())
        .is_ok_and(|rows| done.unclaimed_in(&rows)))
}

/// The rows a lent run becomes, its prompt cast by `into`; none when declined.
pub(super) fn prepare(
    state: &EngineState,
    nursery: &Nursery,
    inputs: &NonEmpty<(PostId, Input)>,
    into: impl FnOnce(String, Voice, Option<String>) -> LocalTranscript,
) -> Vec<Authored> {
    if !vet(state, &inputs.first.1) {
        return Vec::new();
    }
    let Some((
        display,
        Prompt {
            text,
            voice,
            preface,
        },
    )) = admit(nursery, &inputs.first.1, &inputs.rest)
    else {
        return Vec::new();
    };
    display
        .into_iter()
        .map(|display| Authored::Present(display.into()))
        .chain([Authored::Transcript(into(text, voice, preface))])
        .collect()
}

pub(super) fn admit(
    nursery: &Nursery,
    head: &Input,
    rest: &[(PostId, Input)],
) -> Option<(Option<Display>, Prompt)> {
    let (display, text, voice, preface) = match head {
        Input::Human { text, preface } => {
            let mut text = text.clone();
            for (_, input) in rest {
                let Input::Human { text: fragment, .. } = input else {
                    unreachable!("only human input forms a run");
                };
                text.push('\n');
                text.push_str(fragment);
            }
            (None, text, Voice::Human, preface.clone())
        }
        Input::Seed { kind, text } => (
            None,
            text.clone(),
            match kind {
                SeedKind::Prompt => Voice::Human,
                SeedKind::Continue => Voice::Harness,
            },
            None,
        ),
        Input::Task(message) => (None, message.text.clone(), Voice::Peer, None),
        Input::Message(message) => (None, message.render(), Voice::Peer, None),
        Input::Child {
            id,
            name,
            status,
            elapsed,
        } => {
            if !nursery.contains(*id) {
                return None;
            }
            let text = notice(name, status, *elapsed);
            let display = Display::SubagentDone {
                name: name.to_string(),
                outcome: status.as_ref().map(|_| ()),
                elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            };
            (Some(display), text, Voice::Harness, None)
        }
        Input::Wakeup { text, .. } => (None, text.clone(), Voice::Wakeup, None),
        Input::Surface { done } => {
            let display = done.clone().map(completion_display);
            (display, surface_notice(done.as_ref()), Voice::Harness, None)
        }
    };
    Some((
        display,
        Prompt {
            text,
            voice,
            preface,
        },
    ))
}

#[cfg(test)]
impl crate::agent::Agent {
    pub(crate) fn prompt_for_input(&self, input: &Input) -> Option<Prompt> {
        if !vet(&self.state, input) {
            return None;
        }
        admit(&self.body.nursery, input, &[]).map(|(_, prompt)| prompt)
    }
}

#[cfg(test)]
mod tests;
