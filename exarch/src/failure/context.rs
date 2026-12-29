//! Conversation context and turn-span failure facts.

use super::joined;
use super::record::RecordReadFailure;
use ral_core::data::datum::Datum;
use ral_core::fact::Count;
use ral_core::text::plural;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct TurnSpan {
    pub from: Count,
    pub to: Count,
}

/// A turn span named last turn first (`from > to`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("turn span starts at {from} after its end {to}")]
pub struct InvertedTurnSpan {
    pub from: Count,
    pub to: Count,
}

/// Why a list of gists is refused.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum GistFault {
    #[error("{} is listed twice. List it once.", .0.ids())]
    Twice(TurnSpan),
    /// There is no such turn.
    #[error("There is no turn {0}. Name turns that `list and `open show.")]
    Missing(Count),
    #[error("Turn {0} is the one you are writing. End the stretch before it.")]
    Writing(Count),
    /// An end of `stretch` falls inside `gist`. `whole` covers both; `short`
    /// is what is left of `stretch` outside.
    #[error(
        "{} cuts the gist {}. Cover it whole ({}) or {} ({}).",
        .stretch.ids(),
        .gist.ids(),
        .whole.ids(),
        keeping(stretch, short),
        .short.ids()
    )]
    Cuts {
        stretch: TurnSpan,
        gist: TurnSpan,
        whole: TurnSpan,
        short: TurnSpan,
    },
    /// `stretch` would open into `count` nodes; gists over `parts` divide them.
    #[error(
        "{} would open into {count} things; the limit is {limit}. Add gists for its parts to \
         this list, such as {}.",
        .stretch.ids(),
        gists_over(parts)
    )]
    Wide {
        stretch: TurnSpan,
        count: Count,
        limit: Count,
        parts: Vec<TurnSpan>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ContextFailure {
    #[error("there is no turn {0}")]
    NoTurn(Count),
    #[error("there is no gist over {}", .0.describe())]
    NoGist(TurnSpan),
    #[error(
        "`read gives at most {limit} turns, and this stretch holds {turns}; read a shorter one"
    )]
    ReadTooWide { turns: Count, limit: Count },
    /// Every fault of one list.
    #[error("{}", joined(.0, "\n"))]
    Gists(Vec<GistFault>),
    #[error("turn {0} is being written now")]
    CurrentlyWritten(Count),
    /// A rewind to `turn` would cut the gist that the context shows.
    #[error(
        "turn {turn} lies inside the gist over {}, which the context shows in place of those turns",
        .gist.describe()
    )]
    RewindIntoGist { turn: Count, gist: TurnSpan },
    #[error("turn {turn} could not be read back from {record} (source agent {source}): {cause}")]
    ReadBack {
        turn: Count,
        /// Raw, so that `thiserror` does not take it for the error's source.
        r#source: Count,
        record: String,
        cause: RecordReadFailure,
    },
    #[error("{}", mutation(*operation, state))]
    Mutation {
        operation: ContextOperation,
        state: ContextState,
    },
    #[error("cannot accept a steering prompt: no turn is being written")]
    SteeringWithoutTurn,
    #[error("a {0} message arrived where the assistant's reply was expected")]
    AssistantRole(String),
    #[error("cannot record tool call {got:?}: the log awaits tool call {next:?}")]
    NotNextCall { next: String, got: String },
    #[error(
        "a tool call has an empty id; the log awaits an assistant message with nonempty call ids"
    )]
    EmptyCallId,
    #[error(
        "tool call id {0:?} is repeated; the log awaits an assistant message with distinct call ids"
    )]
    RepeatedCallId(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum ContextOperation {
    RenderRequest,
    AcceptUser,
    AcceptSteering,
    AppendAssistant,
    DispatchCall,
    CompleteCall,
    AnswerCall,
    Clear,
    Rewind,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ContextState {
    #[error("ready for your next prompt")]
    ReadyForUser,
    #[error("waiting for the model's reply")]
    AwaitingAssistantAfterUser,
    #[error(
        "waiting for {}{}",
        plural(.pending.to_u64(), "tool result"),
        if *dispatched { ", with one call dispatched" } else { "" }
    )]
    AwaitingToolResults { pending: Count, dispatched: bool },
    #[error("waiting for the model to read the tool results")]
    AwaitingAssistantAfterToolResults,
}

impl TurnSpan {
    /// `12`, or `12–40`: the ids alone.
    fn ids(&self) -> String {
        if self.from == self.to {
            self.from.to_string()
        } else {
            format!("{}–{}", self.from, self.to)
        }
    }

    fn describe(&self) -> String {
        if self.from == self.to {
            format!("turn {}", self.from)
        } else {
            format!("turns {}–{}", self.from, self.to)
        }
    }
}

/// What the stretch that cuts a gist can do without covering it.
fn keeping(stretch: &TurnSpan, short: &TurnSpan) -> &'static str {
    if short.from == stretch.from {
        "stop before it"
    } else {
        "start after it"
    }
}

fn gists_over(parts: &[TurnSpan]) -> String {
    let parts = parts
        .iter()
        .map(|TurnSpan { from, to }| format!("[from: {from}, to: {to}, …]"));
    joined(parts, ", ")
}

impl ContextFailure {
    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::RewindIntoGist { gist, .. } => {
                let TurnSpan { from, to } = gist;
                let past = to.to_u64().checked_add(1);
                vec![past.map_or_else(
                    || format!("rewind to turn {from}"),
                    |next| format!("rewind to turn {from} or to turn {next}"),
                )]
            }
            Self::NoGist(_) => {
                vec!["`list and `open show the gists there are".into()]
            }
            Self::CurrentlyWritten(_) => vec!["end the stretch before it".into()],
            Self::ReadBack { .. } => vec![
                "check that the recorded session file is present, readable, and unchanged; was its directory moved, copied or edited?".into(),
            ],
            Self::NoTurn(_)
            | Self::ReadTooWide { .. }
            | Self::Gists(_)
            | Self::Mutation { .. }
            | Self::SteeringWithoutTurn
            | Self::AssistantRole(_)
            | Self::NotNextCall { .. }
            | Self::EmptyCallId
            | Self::RepeatedCallId(_) => Vec::new(),
        }
    }
}

fn mutation(operation: ContextOperation, state: &ContextState) -> String {
    match operation {
        ContextOperation::RenderRequest => {
            format!("cannot render request while the session is {state}")
        }
        ContextOperation::AcceptUser => {
            format!("cannot accept a new user prompt while the session is {state}")
        }
        ContextOperation::AcceptSteering => match state {
            ContextState::ReadyForUser => format!(
                "cannot accept a steering prompt while the session is {state}; send a new user prompt"
            ),
            ContextState::AwaitingToolResults { .. } => format!(
                "tool results must be complete before accepting a steering prompt; the session is {state}"
            ),
            ContextState::AwaitingAssistantAfterUser
            | ContextState::AwaitingAssistantAfterToolResults => {
                format!("cannot accept a steering prompt while the session is {state}")
            }
        },
        ContextOperation::AppendAssistant => {
            format!("assistant message is not expected while the session is {state}")
        }
        ContextOperation::DispatchCall => {
            format!("cannot dispatch a tool call while the session is {state}")
        }
        ContextOperation::CompleteCall => {
            format!("cannot complete a dispatched tool call while the session is {state}")
        }
        ContextOperation::AnswerCall => {
            format!("cannot answer an undispatched tool call while the session is {state}")
        }
        ContextOperation::Clear => {
            format!("cannot clear while the session is {state}")
        }
        ContextOperation::Rewind => {
            format!("cannot rewind while the session is {state}")
        }
    }
}
