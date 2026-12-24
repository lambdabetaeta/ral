//! Admitting a lent input before committing what it becomes.

use crate::agent::{Body, EngineState};
use crate::bus::Extra;
use crate::record::{
    AgentId, Authored, Display, LocalTranscript, NonEmpty, Post, PostId, SeedKind, Sender, Voice,
    joined,
};
use crate::shell_eval::surface::completion_display;
use ral_core::carrier::Unanswered;
use ral_core::process::Scope;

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

fn vet(state: &EngineState, extra: Option<&Extra>, within: Option<&Scope>) -> bool {
    let Some(Extra::Done(done)) = extra else {
        return true;
    };
    let EngineState::Live { engine } = state else {
        return false;
    };
    match engine.read(within, |transport| transport.workers()) {
        Ok(rows) => done.unclaimed_in(&rows),
        Err(Unanswered::Disconnected(_)) => false,
        // Told twice is better than never.
        Err(Unanswered::GivenUp(_)) => true,
    }
}

/// The rows a lent run becomes, its prompt cast by `into`; none when declined. `within` stops a
/// wait for the engine.
pub(super) fn prepare(
    state: &EngineState,
    posts: &NonEmpty<(PostId, Post)>,
    extra: Option<&Extra>,
    within: Option<&Scope>,
    into: impl FnOnce(String, Voice, Option<String>) -> LocalTranscript,
) -> Vec<Authored> {
    if !vet(state, extra, within) {
        return Vec::new();
    }
    let text = joined(posts.iter().map(|(_, post)| post));
    let Some((
        display,
        Prompt {
            text,
            voice,
            preface,
        },
    )) = admit(&posts.first.1.sender, text, extra)
    else {
        return Vec::new();
    };
    display
        .into_iter()
        .map(|display| Authored::Present(display.into()))
        .chain([Authored::Transcript(into(text, voice, preface))])
        .collect()
}

/// The prompt `text` makes, and what to show with it; `None` declines it.
fn admit(
    sender: &Sender,
    text: String,
    extra: Option<&Extra>,
) -> Option<(Option<Display>, Prompt)> {
    let voice = match sender {
        Sender::Human { .. } | Sender::Seed(SeedKind::Prompt) => Voice::Human,
        Sender::Seed(SeedKind::Continue) | Sender::Report { .. } | Sender::Surface => Voice::Relay,
        Sender::Agent { .. } => Voice::Peer,
        Sender::Wakeup { .. } => Voice::Wakeup,
        Sender::Command(_) => return None,
    };
    let preface = match sender {
        Sender::Human { preface } => preface.clone(),
        _ => None,
    };
    let display = match extra {
        Some(Extra::Ended {
            name,
            outcome,
            elapsed,
        }) => Some(Display::SubagentDone {
            name: name.to_string(),
            outcome: outcome.as_ref().map(|_| ()),
            elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        }),
        Some(Extra::Done(done)) => Some(completion_display(done.clone())),
        Some(Extra::Command(_)) | None => None,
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
    pub(crate) fn prompt_for_input(
        &self,
        sender: &Sender,
        text: &str,
        extra: Option<&Extra>,
    ) -> Option<Prompt> {
        if !vet(&self.state, extra, None) {
            return None;
        }
        admit(sender, text.into(), extra).map(|(_, prompt)| prompt)
    }
}

#[cfg(test)]
mod tests;
