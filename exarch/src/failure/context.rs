//! Conversation context and turn-span failure facts.

use super::record::RecordReadFailure;
use ral_core::fact::Count;
use ral_core::{label, record, variant};
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSpan {
    pub from: Count,
    pub to: Count,
}
record!(TurnSpan {
    from: "from",
    to: "to"
});

/// A turn span named last turn first (`from > to`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvertedTurnSpan {
    pub from: Count,
    pub to: Count,
}

/// Why a list of gists is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GistFault {
    Twice(TurnSpan),
    /// There is no such turn.
    Missing(Count),
    Writing(Count),
    /// An end of `stretch` falls inside `gist`. `whole` covers both; `short`
    /// is what is left of `stretch` outside.
    Cuts {
        stretch: TurnSpan,
        gist: TurnSpan,
        whole: TurnSpan,
        short: TurnSpan,
    },
    /// `stretch` would open into `count` nodes; gists over `parts` divide them.
    Wide {
        stretch: TurnSpan,
        count: Count,
        limit: Count,
        parts: Vec<TurnSpan>,
    },
}
variant!(GistFault {
    Twice(TurnSpan): "twice",
    Missing(Count): "missing",
    Writing(Count): "writing",
    Cuts { stretch: "stretch", gist: "gist", whole: "whole", short: "short" }: "cuts",
    Wide { stretch: "stretch", count: "count", limit: "limit", parts: "parts" }: "wide",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextFailure {
    NoTurn(Count),
    NoGist(TurnSpan),
    ReadTooWide {
        turns: Count,
        limit: Count,
    },
    /// Every fault of one list.
    Gists(Vec<GistFault>),
    CurrentlyWritten(Count),
    /// A rewind to `turn` would cut the gist that the context shows.
    RewindIntoGist {
        turn: Count,
        gist: TurnSpan,
    },
    ReadBack {
        turn: Count,
        source: Count,
        record: String,
        cause: RecordReadFailure,
    },
    Mutation {
        operation: ContextOperation,
        state: ContextState,
    },
    SteeringWithoutTurn,
    AssistantRole(String),
    NotNextCall {
        next: String,
        got: String,
    },
    EmptyCallId,
    RepeatedCallId(String),
}
variant!(ContextFailure {
    NoTurn(Count): "no-turn",
    NoGist(TurnSpan): "no-gist",
    ReadTooWide { turns: "turns", limit: "limit" }: "read-too-wide",
    Gists(Vec<GistFault>): "gists",
    CurrentlyWritten(Count): "currently-written",
    RewindIntoGist { turn: "turn", gist: "gist" }: "rewind-into-gist",
    ReadBack { turn: "turn", source: "source", record: "record", cause: "cause" }: "read-back",
    Mutation { operation: "operation", state: "state" }: "mutation",
    SteeringWithoutTurn: "steering-without-turn",
    AssistantRole(String): "assistant-role",
    NotNextCall { next: "next", got: "got" }: "not-next-call",
    EmptyCallId: "empty-call-id",
    RepeatedCallId(String): "repeated-call-id",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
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
label!(ContextOperation);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextState {
    ReadyForUser,
    AwaitingAssistantAfterUser,
    AwaitingToolResults { pending: Count, dispatched: bool },
    AwaitingAssistantAfterToolResults,
}
variant!(ContextState {
    ReadyForUser: "ready-for-user",
    AwaitingAssistantAfterUser: "awaiting-assistant-after-user",
    AwaitingToolResults { pending: "pending", dispatched: "dispatched" }: "awaiting-tool-results",
    AwaitingAssistantAfterToolResults: "awaiting-assistant-after-tool-results",
});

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

impl GistFault {
    /// The fault and its cure.
    fn describe(&self) -> String {
        match self {
            Self::Twice(span) => format!("{} is listed twice. List it once.", span.ids()),
            Self::Missing(turn) => {
                format!("There is no turn {turn}. Name turns that `list and `open show.")
            }
            Self::Writing(turn) => {
                format!("Turn {turn} is the one you are writing. End the stretch before it.")
            }
            Self::Cuts {
                stretch,
                gist,
                whole,
                short,
            } => {
                let keep = if short.from == stretch.from {
                    "stop before it"
                } else {
                    "start after it"
                };
                format!(
                    "{} cuts the gist {}. Cover it whole ({}) or {keep} ({}).",
                    stretch.ids(),
                    gist.ids(),
                    whole.ids(),
                    short.ids()
                )
            }
            Self::Wide {
                stretch,
                count,
                limit,
                parts,
            } => {
                let parts: Vec<_> = parts
                    .iter()
                    .map(|TurnSpan { from, to }| format!("[from: {from}, to: {to}, …]"))
                    .collect();
                format!(
                    "{} would open into {count} things; the limit is {limit}. Add gists for \
                     its parts to this list, such as {}.",
                    stretch.ids(),
                    parts.join(", ")
                )
            }
        }
    }
}

impl fmt::Display for InvertedTurnSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "turn span starts at {} after its end {}",
            self.from, self.to
        )
    }
}

impl std::error::Error for InvertedTurnSpan {}

impl ContextFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::NoTurn(turn) => format!("there is no turn {turn}"),
            Self::NoGist(span) => format!("there is no gist over {}", span.describe()),
            Self::ReadTooWide { turns, limit } => format!(
                "`read gives at most {limit} turns, and this stretch holds {turns}; \
                 read a shorter one"
            ),
            Self::Gists(faults) => {
                let lines: Vec<_> = faults.iter().map(GistFault::describe).collect();
                lines.join("\n")
            }
            Self::CurrentlyWritten(turn) => format!("turn {turn} is being written now"),
            Self::RewindIntoGist { turn, gist } => format!(
                "turn {turn} lies inside the gist over {}, which the context shows in place of those turns",
                gist.describe()
            ),
            Self::ReadBack {
                turn,
                source,
                record,
                cause,
            } => format!(
                "turn {turn} could not be read back from {record} (source agent {source}): {}",
                cause.describe()
            ),
            Self::Mutation { operation, state } => {
                let state_text = state.describe();
                match operation {
                    ContextOperation::RenderRequest => {
                        format!("cannot render request while the session is {state_text}")
                    }
                    ContextOperation::AcceptUser => {
                        format!("cannot accept a new user prompt while the session is {state_text}")
                    }
                    ContextOperation::AcceptSteering => match state {
                        ContextState::ReadyForUser => format!(
                            "cannot accept a steering prompt while the session is {state_text}; send a new user prompt"
                        ),
                        ContextState::AwaitingToolResults { .. } => format!(
                            "tool results must be complete before accepting a steering prompt; the session is {state_text}"
                        ),
                        ContextState::AwaitingAssistantAfterUser
                        | ContextState::AwaitingAssistantAfterToolResults => {
                            format!(
                                "cannot accept a steering prompt while the session is {state_text}"
                            )
                        }
                    },
                    ContextOperation::AppendAssistant => {
                        format!(
                            "assistant message is not expected while the session is {state_text}"
                        )
                    }
                    ContextOperation::DispatchCall => {
                        format!("cannot dispatch a tool call while the session is {state_text}")
                    }
                    ContextOperation::CompleteCall => {
                        format!("cannot complete a dispatched tool call while the session is {state_text}")
                    }
                    ContextOperation::AnswerCall => {
                        format!("cannot answer an undispatched tool call while the session is {state_text}")
                    }
                    ContextOperation::Clear => {
                        format!("cannot clear while the session is {state_text}")
                    }
                    ContextOperation::Rewind => {
                        format!("cannot rewind while the session is {state_text}")
                    }
                }
            }
            Self::SteeringWithoutTurn => {
                "cannot accept a steering prompt: no turn is being written".into()
            }
            Self::AssistantRole(found) => {
                format!("a {found} message arrived where the assistant's reply was expected")
            }
            Self::NotNextCall { next, got } => {
                format!("cannot record tool call {got:?}: the log awaits tool call {next:?}")
            }
            Self::EmptyCallId => {
                "a tool call has an empty id; the log awaits an assistant message with nonempty call ids".into()
            }
            Self::RepeatedCallId(id) => format!(
                "tool call id {id:?} is repeated; the log awaits an assistant message with distinct call ids"
            ),
        }
    }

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

impl ContextState {
    fn describe(&self) -> String {
        match self {
            Self::ReadyForUser => "ready for your next prompt".into(),
            Self::AwaitingAssistantAfterUser => "waiting for the model's reply".into(),
            Self::AwaitingToolResults {
                pending,
                dispatched,
            } => format!(
                "waiting for {pending} tool result{}{}",
                if pending.to_u64() == 1 { "" } else { "s" },
                if *dispatched {
                    ", with one call dispatched"
                } else {
                    ""
                }
            ),
            Self::AwaitingAssistantAfterToolResults => {
                "waiting for the model to read the tool results".into()
            }
        }
    }
}
