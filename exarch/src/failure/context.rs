//! Conversation context and turn-span failure facts.

use super::provider::ProviderMessageRole;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextFailure {
    EmptySelection,
    TurnNotRecorded {
        turn: Count,
        reach: Option<Count>,
    },
    Withdrawn {
        turn: Count,
        evidence: WithdrawalEvidence,
    },
    CurrentlyWritten(Count),
    StraddledEviction {
        requested: TurnSpan,
        covering: TurnSpan,
    },
    ReadBack {
        turn: Count,
        source: Count,
        record: String,
        cause: RecordReadFailure,
    },
    MissingInheritedOpener {
        turn: Count,
        source: Count,
        record: String,
    },
    MismatchedInheritedOpener {
        turn: Count,
        source: Count,
        record: String,
        expected_role: String,
        found_turn: Count,
        found_role: String,
    },
    InadmissibleInheritedRecord {
        turn: Count,
        source: Count,
        record: String,
        commit: Count,
        index: Count,
    },
    Mutation {
        operation: ContextOperation,
        state: ContextState,
    },
    SteeringWithoutTurn,
    AssistantRole(ProviderMessageRole),
    NotNextCall {
        next: String,
        got: String,
    },
    EmptyCallId,
    RepeatedCallId(String),
}
variant!(ContextFailure {
    EmptySelection: "empty-selection",
    TurnNotRecorded { turn: "turn", reach: "reach" }: "turn-not-recorded",
    Withdrawn { turn: "turn", evidence: "evidence" }: "withdrawn",
    CurrentlyWritten(Count): "currently-written",
    StraddledEviction { requested: "requested", covering: "covering" }: "straddled-eviction",
    ReadBack { turn: "turn", source: "source", record: "record", cause: "cause" }: "read-back",
    MissingInheritedOpener { turn: "turn", source: "source", record: "record" }: "missing-inherited-opener",
    MismatchedInheritedOpener { turn: "turn", source: "source", record: "record", expected_role: "expected-role", found_turn: "found-turn", found_role: "found-role" }: "mismatched-inherited-opener",
    InadmissibleInheritedRecord { turn: "turn", source: "source", record: "record", commit: "commit", index: "index" }: "inadmissible-inherited-record",
    Mutation { operation: "operation", state: "state" }: "mutation",
    SteeringWithoutTurn: "steering-without-turn",
    AssistantRole(ProviderMessageRole): "assistant-role",
    NotNextCall { next: "next", got: "got" }: "not-next-call",
    EmptyCallId: "empty-call-id",
    RepeatedCallId(String): "repeated-call-id",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ContextOperation {
    RenderRequest,
    Import,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithdrawalEvidence {
    Unavailable,
    EarliestRetained(Count),
    NothingRetained,
}
variant!(WithdrawalEvidence {
    Unavailable: "unavailable",
    EarliestRetained(Count): "earliest-retained",
    NothingRetained: "nothing-retained",
});

impl TurnSpan {
    fn describe(&self) -> String {
        if self.from == self.to {
            format!("turn {}", self.from)
        } else {
            format!("turns {}–{}", self.from, self.to)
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
            Self::EmptySelection => "`turns` names no turn".into(),
            Self::TurnNotRecorded { turn, reach } => match reach {
                Some(reach) => format!("turn {turn} is not recorded: the latest is {reach}"),
                None => format!("turn {turn} is not recorded: nothing has been recorded yet"),
            },
            Self::Withdrawn { turn, evidence } => match evidence {
                WithdrawalEvidence::Unavailable => {
                    format!(
                        "turn {turn} was rewound or cleared away: it is no longer in your context"
                    )
                }
                WithdrawalEvidence::EarliestRetained(reach) => format!(
                    "turn {turn} was already rewound or cleared away; the earliest you can rewind to is turn {reach}"
                ),
                WithdrawalEvidence::NothingRetained => format!(
                    "turn {turn} was already rewound or cleared away; nothing has been said since the last /clear or /rewind"
                ),
            },
            Self::CurrentlyWritten(turn) => format!("turn {turn} is being written now"),
            Self::StraddledEviction {
                requested,
                covering,
            } => format!(
                "{} cuts the eviction over {}; the covered turns stand together under one note",
                requested.describe(),
                covering.describe()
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
            Self::MissingInheritedOpener { turn, source, record } => format!(
                "turn {turn} cannot be inherited from {record} (source agent {source}): its pointer does not begin with a turn opener"
            ),
            Self::MismatchedInheritedOpener {
                turn,
                source,
                record,
                expected_role,
                found_turn,
                found_role,
            } => format!(
                "turn {turn} cannot be inherited from {record} (source agent {source}): expected an opener for {expected_role} turn {turn}, found one for {found_role} turn {found_turn}"
            ),
            Self::InadmissibleInheritedRecord {
                turn,
                source,
                record,
                commit,
                index,
            } => format!(
                "turn {turn} cannot be inherited from {record} (source agent {source}): record {index} of commit {commit} is inadmissible in that turn"
            ),
            Self::Mutation { operation, state } => {
                let state_text = state.describe();
                match operation {
                    ContextOperation::RenderRequest => {
                        format!("cannot render request while the session is {state_text}")
                    }
                    ContextOperation::Import => {
                        format!("cannot import context while the session is {state_text}")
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
            Self::AssistantRole(found) => format!(
                "a {} message arrived where the assistant's reply was expected",
                found.describe()
            ),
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
            Self::StraddledEviction { covering, .. } => {
                let TurnSpan { from, to } = covering;
                vec![
                    format!("for an eviction, name from: {from}, to: {to} whole, or leave it"),
                    match to.to_u64().checked_add(1) {
                        Some(next) => format!(
                            "to rewind around this note, use its boundaries: turn {from} or turn {next}"
                        ),
                        None => format!(
                            "to rewind around this note, use its first boundary: turn {from}"
                        ),
                    },
                ]
            }
            Self::ReadBack { .. } => vec![
                "check that the recorded session file is present, readable, and unchanged; was its directory moved, copied or edited?".into(),
            ],
            Self::MissingInheritedOpener { .. }
            | Self::MismatchedInheritedOpener { .. }
            | Self::InadmissibleInheritedRecord { .. } => vec![
                "check that the inherited turn points to its original records in log order".into(),
            ],
            Self::EmptySelection
            | Self::TurnNotRecorded { .. }
            | Self::Withdrawn { .. }
            | Self::CurrentlyWritten(_)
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
