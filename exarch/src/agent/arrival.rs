//! Admitting an offered input before committing what it becomes.

use crate::agent::{Body, EngineState};
use crate::bus::PostDetail;
use crate::record::{
    AgentId, Authored, LocalTranscript, NonEmpty, Post, PostId, SeedKind, Sender, UserMessage,
    ViewEvent, Voice, joined,
};
use crate::shell_eval::surface::completion_display;
use ral_core::carrier::WaitError;

pub(crate) struct Prompt {
    pub(crate) text: String,
    pub(crate) voice: Voice,
}

#[cfg(test)]
impl Prompt {
    pub(crate) fn human(text: String) -> Self {
        Self {
            text,
            voice: Voice::Human,
        }
    }
}

pub(super) fn join(body: &mut Body, id: AgentId) {
    body.failures.extend(body.nursery.join(id));
}

fn vet(state: &EngineState, extra: Option<&PostDetail>) -> bool {
    let Some(PostDetail::Done(done)) = extra else {
        return true;
    };
    let EngineState::Live { engine } = state else {
        return false;
    };
    match engine.workers_at_once() {
        Ok(rows) => done.unclaimed_in(&rows),
        Err(WaitError::Disconnected(_)) => false,
        // Told twice is better than never.
        Err(WaitError::GivenUp(_)) => true,
    }
}

/// The rows an offered run becomes, its prompt cast by `into`; none when declined.
pub(super) fn prepare(
    state: &EngineState,
    posts: &NonEmpty<(PostId, Post)>,
    extra: Option<&PostDetail>,
    into: impl FnOnce(String, Voice) -> LocalTranscript,
) -> Vec<Authored> {
    if !vet(state, extra) {
        return Vec::new();
    }
    let UserMessage { text, pictures } = joined(posts.iter().map(|(_, post)| post));
    let Some((display, Prompt { text, voice })) = admit(&posts.first.1.sender, text, extra) else {
        return Vec::new();
    };
    display
        .into_iter()
        .map(|display| Authored::Side(display.into()))
        .chain([Authored::Transcript(into(text, voice))])
        .chain((pictures.into_iter()).map(|p| Authored::Transcript(LocalTranscript::Attached(p))))
        .collect()
}

/// The prompt `text` makes, and what to show with it; `None` declines it.
fn admit(
    sender: &Sender,
    text: String,
    extra: Option<&PostDetail>,
) -> Option<(Option<ViewEvent>, Prompt)> {
    let voice = match sender {
        Sender::Human | Sender::Seed(SeedKind::Prompt) => Voice::Human,
        Sender::Seed(SeedKind::Continue)
        | Sender::Report { .. }
        | Sender::Surface
        | Sender::Answer { .. } => Voice::Relay,
        Sender::Agent { .. } | Sender::Server => Voice::Peer,
        Sender::Wakeup { .. } => Voice::Wakeup,
        Sender::Command(_) => return None,
    };
    let display = match extra {
        Some(PostDetail::Ended {
            name,
            outcome,
            elapsed,
        }) => Some(ViewEvent::SubagentDone {
            name: name.to_string(),
            outcome: outcome.as_ref().map(|_| ()),
            elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        }),
        Some(PostDetail::Done(done)) => Some(completion_display(done.clone())),
        Some(PostDetail::Model(_)) | None => None,
    };
    Some((display, Prompt { text, voice }))
}

#[cfg(test)]
impl crate::agent::Agent {
    pub(crate) fn prompt_for_input(
        &self,
        sender: &Sender,
        text: &str,
        extra: Option<&PostDetail>,
    ) -> Option<Prompt> {
        if !vet(&self.state, extra) {
            return None;
        }
        admit(sender, text.into(), extra).map(|(_, prompt)| prompt)
    }
}

#[cfg(test)]
mod tests;
