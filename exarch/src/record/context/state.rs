//! Where the protocol rests and what may follow: the sequencing automaton
//! [`Context::step_transcript`](super::Context::step_transcript) runs, and the readings of it the agent asks for.

use super::{Context, checked_call_ids, is_picture};
use crate::failure::{ContextFailure, ContextOperation, ContextState};
use crate::record::{Locus, Recorded, Transcript};
use genai::chat::ChatRole;
use std::collections::VecDeque;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum State {
    #[default]
    ReadyForUser,
    AwaitingAssistantAfterUser,
    AwaitingToolResults {
        /// Unanswered call ids in order; never empty.
        pending: VecDeque<String>,
        /// The dispatch locus of the front call, if in flight.
        dispatched: Option<Locus>,
    },
    AwaitingAssistantAfterToolResults,
}

impl Context {
    /// Whether a record that opens or extends a turn — a
    /// [`Transcript::UserPrompt`], a [`Transcript::Steering`] line, a
    /// [`Transcript::Notice`], a [`Transcript::Resumed`] — is admissible here.
    /// Weaker than [`State::ReadyForUser`]: work that never reached a reply is
    /// abandoned by the next prompt rather than closed by a fabricated one, so
    /// only outstanding tool calls hold the log.
    pub fn is_ready(&self) -> bool {
        admits_new_turn(&self.state)
    }

    /// The turn being written, when the protocol is mid-turn: the one turn no
    /// gist covers and no read returns, the turns before it having closed.
    /// `None` at [`State::ReadyForUser`], where nothing is in hand, and where
    /// the newest turn has gone: no turn is being written then.
    pub(crate) fn unclosed_turn(&self) -> Option<u64> {
        self.tree
            .newest()
            .filter(|turn| !turn.records().is_empty() && self.is_mid_turn())
            .map(|turn| turn.id)
    }

    /// Whether a turn is open: a reply or a tool result is still owed.
    pub(crate) fn is_mid_turn(&self) -> bool {
        !matches!(self.state, State::ReadyForUser)
    }

    pub(crate) fn is_awaiting_assistant(&self) -> bool {
        matches!(
            self.state,
            State::AwaitingAssistantAfterUser | State::AwaitingAssistantAfterToolResults
        )
    }

    /// Unanswered calls, starting with the next call to answer.
    pub fn pending_calls(&self) -> impl Iterator<Item = &str> {
        match &self.state {
            State::AwaitingToolResults { pending, .. } => Some(pending),
            State::ReadyForUser
            | State::AwaitingAssistantAfterUser
            | State::AwaitingAssistantAfterToolResults => None,
        }
        .into_iter()
        .flatten()
        .map(String::as_str)
    }

    pub fn in_flight(&self) -> Option<&Locus> {
        match &self.state {
            State::AwaitingToolResults { dispatched, .. } => dispatched.as_ref(),
            State::ReadyForUser
            | State::AwaitingAssistantAfterUser
            | State::AwaitingAssistantAfterToolResults => None,
        }
    }

    pub(crate) fn mutation_failure(&self, operation: ContextOperation) -> ContextFailure {
        let state = match &self.state {
            State::ReadyForUser => ContextState::ReadyForUser,
            State::AwaitingAssistantAfterUser => ContextState::AwaitingAssistantAfterUser,
            State::AwaitingToolResults {
                pending,
                dispatched,
            } => ContextState::AwaitingToolResults {
                pending: pending.len().into(),
                dispatched: dispatched.is_some(),
            },
            State::AwaitingAssistantAfterToolResults => {
                ContextState::AwaitingAssistantAfterToolResults
            }
        };
        ContextFailure::Mutation { operation, state }
    }
}

pub(super) fn transition(state: &State, record: &Recorded<Transcript>) -> Option<State> {
    match record.value() {
        Transcript::UserPrompt { .. }
        | Transcript::Steering { .. }
        | Transcript::Notice { .. }
        | Transcript::Briefed { .. } => {
            admits_new_turn(state).then_some(State::AwaitingAssistantAfterUser)
        }
        Transcript::AssistantMessage { message, .. } => {
            if message.role != ChatRole::Assistant
                || !matches!(
                    state,
                    State::AwaitingAssistantAfterUser | State::AwaitingAssistantAfterToolResults
                )
            {
                return None;
            }
            let pending = checked_call_ids(message).ok()?;
            Some(if pending.is_empty() {
                State::ReadyForUser
            } else {
                State::AwaitingToolResults {
                    pending,
                    dispatched: None,
                }
            })
        }
        Transcript::ToolDispatched { id } => {
            let State::AwaitingToolResults {
                pending,
                dispatched: None,
            } = state
            else {
                return None;
            };
            (pending.front() == Some(id)).then(|| State::AwaitingToolResults {
                pending: pending.clone(),
                dispatched: Some(record.locus().clone()),
            })
        }
        Transcript::ToolResult(result) => {
            let State::AwaitingToolResults { pending, .. } = state else {
                return None;
            };
            if pending.front() != Some(&result.id) {
                return None;
            }
            Some(if pending.len() == 1 {
                State::AwaitingAssistantAfterToolResults
            } else {
                let mut pending = pending.clone();
                let _ = pending.pop_front();
                State::AwaitingToolResults {
                    pending,
                    dispatched: None,
                }
            })
        }
        Transcript::Looked { .. } => matches!(
            state,
            State::AwaitingToolResults {
                dispatched: Some(_),
                ..
            }
        )
        .then(|| state.clone()),
        Transcript::Resumed { .. }
        | Transcript::Attached(_)
        | Transcript::Rewound { .. }
        | Transcript::Cleared => admits_new_turn(state).then(|| state.clone()),
        Transcript::System { .. } | Transcript::Gisted { .. } | Transcript::Folded { .. } => {
            Some(state.clone())
        }
    }
}

fn admits_new_turn(state: &State) -> bool {
    !matches!(state, State::AwaitingToolResults { .. })
}

fn turn_start(records: &[Recorded<Transcript>]) -> State {
    if matches!(
        records.first().map(Recorded::value),
        Some(Transcript::AssistantMessage { .. })
    ) {
        State::AwaitingAssistantAfterUser
    } else {
        State::ReadyForUser
    }
}

/// Where the automaton rests after a resident turn's records.
pub(super) fn resting(records: &[Recorded<Transcript>]) -> State {
    // A turn keeps no dispatch to admit a picture by, and a picture moves nothing.
    let moving = records.iter().filter(|record| !is_picture(record));
    moving.fold(turn_start(records), |state, record| {
        transition(&state, record).expect("a resident turn holds only admitted records")
    })
}
