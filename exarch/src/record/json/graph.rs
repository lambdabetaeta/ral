//! Complete serialization mirrors; domain checks precede semantic hydration.
use super::{
    BlockId, Cause, Count, CountRule, DecodeCause, DecodeFailure, Disconnect, Display, Done,
    EnquiryAction, Fields, Forensic, JsonEncodeFailure, JsonRef, Lineage, Mirror, RawCard,
    RawChange, RawDatum, RawFOValue, RawProviderError, RawSelected, RawSpanRow, RawVia,
    RecordedGrants, Serialize, Spent, Started, Status, Tuning, Usage, Verdict, duplicate, external,
    length, missing, on_json_stack, required_payload, unit,
};
#[derive(Debug, Serialize)]
pub(crate) struct RawStarted {
    lineage: Lineage,
    name: String,
    selected: RawSelected,
    grants: RawDatum<RecordedGrants>,
}
impl Mirror for RawStarted {
    type Value = Started;
    fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        let fields = Fields::product(value)?;
        read_fields!(fields, true, Self, { lineage: Lineage => required, name: String => required, selected: RawSelected => required, grants: RawDatum<RecordedGrants> => required })
    }
    fn check(&self) -> Result<(), DecodeFailure> {
        self.selected.check().map_err(|e| e.field("selected"))?;
        self.grants.check().map_err(|e| e.field("grants"))?;
        Ok(())
    }
    fn hydrate(&self) -> Self::Value {
        Started {
            lineage: self.lineage,
            name: self.name.clone(),
            selected: self.selected.hydrate(),
            grants: self.grants.hydrate(),
        }
    }
    fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
        Ok(Self {
            lineage: value.lineage,
            name: value.name.clone(),
            selected: <RawSelected as Mirror>::from_value(&value.selected)
                .map_err(|e| e.field("selected"))?,
            grants: <RawDatum<RecordedGrants> as Mirror>::from_value(&value.grants)
                .map_err(|e| e.field("grants"))?,
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RawStatus<R> {
    Replied(R),
    Failed(RawDatum<Cause>),
    Stopped,
}
impl<R: Mirror> Mirror for RawStatus<R> {
    type Value = Status<R::Value>;
    fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        on_json_stack(|| {
            let (tag, payload) = external(value, &["replied", "failed", "stopped"])?;
            match tag {
                "replied" => R::read(required_payload(payload, tag)?)
                    .map(Self::Replied)
                    .map_err(|e| e.payload(tag)),
                "failed" => <RawDatum<Cause>>::read(required_payload(payload, tag)?)
                    .map(Self::Failed)
                    .map_err(|e| e.payload(tag)),
                "stopped" => unit(payload, tag).map(|()| Self::Stopped),
                _ => unreachable!("external checked tag"),
            }
        })
    }
    fn check(&self) -> Result<(), DecodeFailure> {
        on_json_stack(|| match self {
            Self::Replied(value) => value.check().map_err(|e| e.payload("replied")),
            Self::Failed(value) => value.check().map_err(|e| e.payload("failed")),
            Self::Stopped => Ok(()),
        })
    }
    fn hydrate(&self) -> Self::Value {
        on_json_stack(|| match self {
            Self::Replied(value) => Status::Replied(value.hydrate()),
            Self::Failed(value) => Status::Failed(value.hydrate()),
            Self::Stopped => Status::Stopped,
        })
    }
    fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
        on_json_stack(|| match value {
            Status::Replied(value) => R::from_value(value)
                .map(Self::Replied)
                .map_err(|e| e.payload("replied")),
            Status::Failed(value) => <RawDatum<Cause> as Mirror>::from_value(value)
                .map(Self::Failed)
                .map_err(|e| e.payload("failed")),
            Status::Stopped => Ok(Self::Stopped),
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RawDisplay {
    Thinking {
        text: String,
    },
    Answer {
        text: String,
    },
    ToolCall {
        tool: String,
        cmd: String,
        summary: Option<String>,
    },
    HarnessCall {
        verb: EnquiryAction,
        subject: Option<String>,
        payload: String,
        failed: bool,
    },
    Verdict {
        call: BlockId,
        verdict: Verdict,
    },
    SubagentDone {
        name: String,
        outcome: RawStatus<()>,
        elapsed_ms: u64,
    },
    Observation {
        value: RawFOValue,
        deferred: bool,
    },
    Change {
        change: RawChange,
        deferred: bool,
    },
    Card {
        card: RawCard,
    },
    Done {
        id: Option<u64>,
        title: String,
        elapsed_ms: Option<u64>,
        outcome: RawDatum<Done>,
    },
    Context {
        rows: Vec<RawSpanRow>,
    },
}
impl Mirror for RawDisplay {
    type Value = Display;
    fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        on_json_stack(|| {
            let (tag, payload) = external(
                value,
                &[
                    "thinking",
                    "answer",
                    "tool_call",
                    "harness_call",
                    "verdict",
                    "subagent_done",
                    "observation",
                    "change",
                    "card",
                    "done",
                    "context",
                ],
            )?;
            match tag {
                "thinking" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Thinking, { text: String => required }))()
                        .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "answer" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Answer, { text: String => required }))()
                        .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "tool_call" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::ToolCall, { tool: String => required, cmd: String => required, summary: Option<String> => optional }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "harness_call" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::HarnessCall, { verb: EnquiryAction => required, subject: Option<String> => optional, payload: String => required, failed: bool => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "verdict" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Verdict, { call: BlockId => required, verdict: Verdict => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "subagent_done" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::SubagentDone, { name: String => required, outcome: RawStatus<()> => required, elapsed_ms: u64 => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "observation" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Observation, { value: RawFOValue => required, deferred: bool => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "change" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Change, { change: RawChange => required, deferred: bool => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "card" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Card, { card: RawCard => required }))()
                        .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "done" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Done, { id: Option<u64> => optional, title: String => required, elapsed_ms: Option<u64> => optional, outcome: RawDatum<Done> => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "context" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Context, { rows: Vec<RawSpanRow> => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                _ => unreachable!("external checked tag"),
            }
        })
    }
    fn check(&self) -> Result<(), DecodeFailure> {
        on_json_stack(|| match self {
            Self::Thinking { text } => (|| {
                text.check().map_err(|e| e.field("text"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("thinking")),
            Self::Answer { text } => (|| {
                text.check().map_err(|e| e.field("text"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("answer")),
            Self::ToolCall { tool, cmd, summary } => (|| {
                tool.check().map_err(|e| e.field("tool"))?;
                cmd.check().map_err(|e| e.field("cmd"))?;
                summary.check().map_err(|e| e.field("summary"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("tool_call")),
            Self::HarnessCall {
                verb,
                subject,
                payload,
                failed,
            } => (|| {
                verb.check().map_err(|e| e.field("verb"))?;
                subject.check().map_err(|e| e.field("subject"))?;
                payload.check().map_err(|e| e.field("payload"))?;
                failed.check().map_err(|e| e.field("failed"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("harness_call")),
            Self::Verdict { call, verdict } => (|| {
                call.check().map_err(|e| e.field("call"))?;
                verdict.check().map_err(|e| e.field("verdict"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("verdict")),
            Self::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => (|| {
                name.check().map_err(|e| e.field("name"))?;
                outcome.check().map_err(|e| e.field("outcome"))?;
                elapsed_ms.check().map_err(|e| e.field("elapsed_ms"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("subagent_done")),
            Self::Observation { value, .. } => value
                .check()
                .map_err(|e| e.field("value").payload("observation")),
            Self::Change { change, .. } => change
                .check()
                .map_err(|e| e.field("change").payload("change")),
            Self::Card { card } => (|| {
                card.check().map_err(|e| e.field("card"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("card")),
            Self::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => (|| {
                id.check().map_err(|e| e.field("id"))?;
                title.check().map_err(|e| e.field("title"))?;
                elapsed_ms.check().map_err(|e| e.field("elapsed_ms"))?;
                outcome.check().map_err(|e| e.field("outcome"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("done")),
            Self::Context { rows } => (|| {
                rows.check().map_err(|e| e.field("rows"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("context")),
        })
    }
    fn hydrate(&self) -> Self::Value {
        on_json_stack(|| match self {
            Self::Thinking { text } => Display::Thinking {
                text: text.hydrate(),
            },
            Self::Answer { text } => Display::Answer {
                text: text.hydrate(),
            },
            Self::ToolCall { tool, cmd, summary } => Display::ToolCall {
                tool: tool.hydrate(),
                cmd: cmd.hydrate(),
                summary: summary.hydrate(),
            },
            Self::HarnessCall {
                verb,
                subject,
                payload,
                failed,
            } => Display::HarnessCall {
                verb: verb.hydrate(),
                subject: subject.hydrate(),
                payload: payload.hydrate(),
                failed: failed.hydrate(),
            },
            Self::Verdict { call, verdict } => Display::Verdict {
                call: call.hydrate(),
                verdict: verdict.hydrate(),
            },
            Self::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => Display::SubagentDone {
                name: name.hydrate(),
                outcome: outcome.hydrate(),
                elapsed_ms: elapsed_ms.hydrate(),
            },
            Self::Observation { value, deferred } => Display::Observation {
                value: value.hydrate(),
                deferred: *deferred,
            },
            Self::Change { change, deferred } => Display::Change {
                change: change.hydrate(),
                deferred: *deferred,
            },
            Self::Card { card } => Display::Card {
                card: card.hydrate(),
            },
            Self::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => Display::Done {
                id: id.hydrate(),
                title: title.hydrate(),
                elapsed_ms: elapsed_ms.hydrate(),
                outcome: outcome.hydrate(),
            },
            Self::Context { rows } => Display::Context {
                rows: rows.hydrate(),
            },
        })
    }
    fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
        on_json_stack(|| match value {
            Display::Thinking { text } => (|| {
                Ok(Self::Thinking {
                    text: <String as Mirror>::from_value(text).map_err(|e| e.field("text"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("thinking")),
            Display::Answer { text } => (|| {
                Ok(Self::Answer {
                    text: <String as Mirror>::from_value(text).map_err(|e| e.field("text"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("answer")),
            Display::ToolCall { tool, cmd, summary } => (|| {
                Ok(Self::ToolCall {
                    tool: <String as Mirror>::from_value(tool).map_err(|e| e.field("tool"))?,
                    cmd: <String as Mirror>::from_value(cmd).map_err(|e| e.field("cmd"))?,
                    summary: <Option<String> as Mirror>::from_value(summary)
                        .map_err(|e| e.field("summary"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("tool_call")),
            Display::HarnessCall {
                verb,
                subject,
                payload,
                failed,
            } => (|| {
                Ok(Self::HarnessCall {
                    verb: <EnquiryAction as Mirror>::from_value(verb)
                        .map_err(|e| e.field("verb"))?,
                    subject: <Option<String> as Mirror>::from_value(subject)
                        .map_err(|e| e.field("subject"))?,
                    payload: <String as Mirror>::from_value(payload)
                        .map_err(|e| e.field("payload"))?,
                    failed: <bool as Mirror>::from_value(failed).map_err(|e| e.field("failed"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("harness_call")),
            Display::Verdict { call, verdict } => (|| {
                Ok(Self::Verdict {
                    call: <BlockId as Mirror>::from_value(call).map_err(|e| e.field("call"))?,
                    verdict: <Verdict as Mirror>::from_value(verdict)
                        .map_err(|e| e.field("verdict"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("verdict")),
            Display::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => (|| {
                Ok(Self::SubagentDone {
                    name: <String as Mirror>::from_value(name).map_err(|e| e.field("name"))?,
                    outcome: <RawStatus<()> as Mirror>::from_value(outcome)
                        .map_err(|e| e.field("outcome"))?,
                    elapsed_ms: <u64 as Mirror>::from_value(elapsed_ms)
                        .map_err(|e| e.field("elapsed_ms"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("subagent_done")),
            Display::Observation { value, deferred } => Ok(Self::Observation {
                value: <RawFOValue as Mirror>::from_value(value)
                    .map_err(|e| e.field("value").payload("observation"))?,
                deferred: *deferred,
            }),
            Display::Change { change, deferred } => Ok(Self::Change {
                change: <RawChange as Mirror>::from_value(change)
                    .map_err(|e| e.field("change").payload("change"))?,
                deferred: *deferred,
            }),
            Display::Card { card } => (|| {
                Ok(Self::Card {
                    card: <RawCard as Mirror>::from_value(card).map_err(|e| e.field("card"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("card")),
            Display::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => (|| {
                Ok(Self::Done {
                    id: <Option<u64> as Mirror>::from_value(id).map_err(|e| e.field("id"))?,
                    title: <String as Mirror>::from_value(title).map_err(|e| e.field("title"))?,
                    elapsed_ms: <Option<u64> as Mirror>::from_value(elapsed_ms)
                        .map_err(|e| e.field("elapsed_ms"))?,
                    outcome: <RawDatum<Done> as Mirror>::from_value(outcome)
                        .map_err(|e| e.field("outcome"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("done")),
            Display::Context { rows } => (|| {
                Ok(Self::Context {
                    rows: <Vec<RawSpanRow> as Mirror>::from_value(rows)
                        .map_err(|e| e.field("rows"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("context")),
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RawForensic {
    EngineDisconnected {
        cause: RawDatum<Disconnect>,
    },
    EngineReplacing {
        cause: RawDatum<Disconnect>,
    },
    TeardownFailed {
        failure: String,
    },
    TurnStarted {
        turn: u64,
        tuning: Tuning,
        #[serde(skip_serializing_if = "Option::is_none")]
        via: Option<RawVia>,
    },
    UsageDelta {
        usage: Usage,
        #[serde(skip_serializing_if = "Option::is_none")]
        generation: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    Cancelled,
    Error {
        text: String,
    },
    Nudge {
        cause: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        spent: Option<Spent>,
    },
    ProviderError {
        error: RawProviderError,
    },
    Retried {
        error: RawProviderError,
    },
    SystemNote {
        text: String,
    },
    HarnessResult {
        text: String,
    },
    Pin {
        key: String,
    },
    Unpin {
        key: String,
    },
    Reap {
        title: String,
        cause: String,
    },
    Prune {
        names: Vec<String>,
        idle_calls: Vec<u64>,
    },
}
impl Mirror for RawForensic {
    type Value = Forensic;
    fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        on_json_stack(|| {
            let (tag, payload) = external(
                value,
                &[
                    "engine_disconnected",
                    "engine_replacing",
                    "teardown_failed",
                    "turn_started",
                    "usage_delta",
                    "cancelled",
                    "error",
                    "nudge",
                    "provider_error",
                    "retried",
                    "system_note",
                    "harness_result",
                    "pin",
                    "unpin",
                    "reap",
                    "prune",
                ],
            )?;
            match tag {
                "engine_disconnected" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::EngineDisconnected, { cause: RawDatum<Disconnect> => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "engine_replacing" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::EngineReplacing, { cause: RawDatum<Disconnect> => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "teardown_failed" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::TeardownFailed, { failure: String => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "turn_started" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::TurnStarted, { turn: u64 => required, tuning: Tuning => required, via: Option<RawVia> => optional }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "usage_delta" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::UsageDelta, { usage: Usage => required, generation: Option<String> => optional, provider: Option<String> => optional }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "cancelled" => unit(payload, tag).map(|()| Self::Cancelled),
                "error" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Error, { text: String => required }))()
                        .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "nudge" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Nudge, { cause: String => required, spent: Option<Spent> => optional }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "provider_error" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::ProviderError, { error: RawProviderError => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "retried" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Retried, { error: RawProviderError => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "system_note" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::SystemNote, { text: String => required }))(
                    )
                    .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "harness_result" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::HarnessResult, { text: String => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "pin" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Pin, { key: String => required }))()
                        .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "unpin" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Unpin, { key: String => required }))()
                        .map_err(|e: DecodeFailure| e.payload(tag))
                }
                "reap" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Reap, { title: String => required, cause: String => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                "prune" => {
                    let fields = Fields::product(required_payload(payload, tag)?)
                        .map_err(|e| e.payload(tag))?;
                    (|| read_fields!(fields, true, Self::Prune, { names: Vec<String> => required, idle_calls: Vec<u64> => required }))().map_err(|e: DecodeFailure| e.payload(tag))
                }
                _ => unreachable!("external checked tag"),
            }
        })
    }
    fn check(&self) -> Result<(), DecodeFailure> {
        on_json_stack(|| match self {
            Self::Cancelled => Ok(()),
            Self::EngineDisconnected { cause } => (|| {
                cause.check().map_err(|e| e.field("cause"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("engine_disconnected")),
            Self::EngineReplacing { cause } => (|| {
                cause.check().map_err(|e| e.field("cause"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("engine_replacing")),
            Self::TeardownFailed { failure } => (|| {
                failure.check().map_err(|e| e.field("failure"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("teardown_failed")),
            Self::TurnStarted { turn, tuning, via } => (|| {
                turn.check().map_err(|e| e.field("turn"))?;
                tuning.check().map_err(|e| e.field("tuning"))?;
                via.check().map_err(|e| e.field("via"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("turn_started")),
            Self::UsageDelta {
                usage,
                generation,
                provider,
            } => (|| {
                usage.check().map_err(|e| e.field("usage"))?;
                generation.check().map_err(|e| e.field("generation"))?;
                provider.check().map_err(|e| e.field("provider"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("usage_delta")),
            Self::Error { text } => (|| {
                text.check().map_err(|e| e.field("text"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("error")),
            Self::Nudge { cause, spent } => (|| {
                cause.check().map_err(|e| e.field("cause"))?;
                spent.check().map_err(|e| e.field("spent"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("nudge")),
            Self::ProviderError { error } => (|| {
                error.check().map_err(|e| e.field("error"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("provider_error")),
            Self::Retried { error } => (|| {
                error.check().map_err(|e| e.field("error"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("retried")),
            Self::SystemNote { text } => (|| {
                text.check().map_err(|e| e.field("text"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("system_note")),
            Self::HarnessResult { text } => (|| {
                text.check().map_err(|e| e.field("text"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("harness_result")),
            Self::Pin { key } => (|| {
                key.check().map_err(|e| e.field("key"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("pin")),
            Self::Unpin { key } => (|| {
                key.check().map_err(|e| e.field("key"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("unpin")),
            Self::Reap { title, cause } => (|| {
                title.check().map_err(|e| e.field("title"))?;
                cause.check().map_err(|e| e.field("cause"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("reap")),
            Self::Prune { names, idle_calls } => (|| {
                names.check().map_err(|e| e.field("names"))?;
                idle_calls.check().map_err(|e| e.field("idle_calls"))?;
                Ok(())
            })()
            .map_err(|e: DecodeFailure| e.payload("prune")),
        })
    }
    fn hydrate(&self) -> Self::Value {
        on_json_stack(|| match self {
            Self::EngineDisconnected { cause } => Forensic::EngineDisconnected {
                cause: cause.hydrate(),
            },
            Self::EngineReplacing { cause } => Forensic::EngineReplacing {
                cause: cause.hydrate(),
            },
            Self::TeardownFailed { failure } => Forensic::TeardownFailed {
                failure: failure.hydrate(),
            },
            Self::TurnStarted { turn, tuning, via } => Forensic::TurnStarted {
                turn: turn.hydrate(),
                tuning: tuning.hydrate(),
                via: via.hydrate(),
            },
            Self::UsageDelta {
                usage,
                generation,
                provider,
            } => Forensic::UsageDelta {
                usage: usage.hydrate(),
                generation: generation.hydrate(),
                provider: provider.hydrate(),
            },
            Self::Cancelled => Forensic::Cancelled,
            Self::Error { text } => Forensic::Error {
                text: text.hydrate(),
            },
            Self::Nudge { cause, spent } => Forensic::Nudge {
                cause: cause.hydrate(),
                spent: spent.hydrate(),
            },
            Self::ProviderError { error } => Forensic::ProviderError {
                error: error.hydrate(),
            },
            Self::Retried { error } => Forensic::Retried {
                error: error.hydrate(),
            },
            Self::SystemNote { text } => Forensic::SystemNote {
                text: text.hydrate(),
            },
            Self::HarnessResult { text } => Forensic::HarnessResult {
                text: text.hydrate(),
            },
            Self::Pin { key } => Forensic::Pin { key: key.hydrate() },
            Self::Unpin { key } => Forensic::Unpin { key: key.hydrate() },
            Self::Reap { title, cause } => Forensic::Reap {
                title: title.hydrate(),
                cause: cause.hydrate(),
            },
            Self::Prune { names, idle_calls } => Forensic::Prune {
                names: names.hydrate(),
                idle_calls: idle_calls.hydrate(),
            },
        })
    }
    fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
        on_json_stack(|| match value {
            Forensic::EngineDisconnected { cause } => (|| {
                Ok(Self::EngineDisconnected {
                    cause: <RawDatum<Disconnect> as Mirror>::from_value(cause)
                        .map_err(|e| e.field("cause"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("engine_disconnected")),
            Forensic::EngineReplacing { cause } => (|| {
                Ok(Self::EngineReplacing {
                    cause: <RawDatum<Disconnect> as Mirror>::from_value(cause)
                        .map_err(|e| e.field("cause"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("engine_replacing")),
            Forensic::TeardownFailed { failure } => (|| {
                Ok(Self::TeardownFailed {
                    failure: <String as Mirror>::from_value(failure)
                        .map_err(|e| e.field("failure"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("teardown_failed")),
            Forensic::TurnStarted { turn, tuning, via } => (|| {
                Ok(Self::TurnStarted {
                    turn: <u64 as Mirror>::from_value(turn).map_err(|e| e.field("turn"))?,
                    tuning: <Tuning as Mirror>::from_value(tuning)
                        .map_err(|e| e.field("tuning"))?,
                    via: <Option<RawVia> as Mirror>::from_value(via).map_err(|e| e.field("via"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("turn_started")),
            Forensic::UsageDelta {
                usage,
                generation,
                provider,
            } => (|| {
                Ok(Self::UsageDelta {
                    usage: <Usage as Mirror>::from_value(usage).map_err(|e| e.field("usage"))?,
                    generation: <Option<String> as Mirror>::from_value(generation)
                        .map_err(|e| e.field("generation"))?,
                    provider: <Option<String> as Mirror>::from_value(provider)
                        .map_err(|e| e.field("provider"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("usage_delta")),
            Forensic::Cancelled => Ok(Self::Cancelled),
            Forensic::Error { text } => (|| {
                Ok(Self::Error {
                    text: <String as Mirror>::from_value(text).map_err(|e| e.field("text"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("error")),
            Forensic::Nudge { cause, spent } => (|| {
                Ok(Self::Nudge {
                    cause: <String as Mirror>::from_value(cause).map_err(|e| e.field("cause"))?,
                    spent: <Option<Spent> as Mirror>::from_value(spent)
                        .map_err(|e| e.field("spent"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("nudge")),
            Forensic::ProviderError { error } => (|| {
                Ok(Self::ProviderError {
                    error: <RawProviderError as Mirror>::from_value(error)
                        .map_err(|e| e.field("error"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("provider_error")),
            Forensic::Retried { error } => (|| {
                Ok(Self::Retried {
                    error: <RawProviderError as Mirror>::from_value(error)
                        .map_err(|e| e.field("error"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("retried")),
            Forensic::SystemNote { text } => (|| {
                Ok(Self::SystemNote {
                    text: <String as Mirror>::from_value(text).map_err(|e| e.field("text"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("system_note")),
            Forensic::HarnessResult { text } => (|| {
                Ok(Self::HarnessResult {
                    text: <String as Mirror>::from_value(text).map_err(|e| e.field("text"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("harness_result")),
            Forensic::Pin { key } => (|| {
                Ok(Self::Pin {
                    key: <String as Mirror>::from_value(key).map_err(|e| e.field("key"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("pin")),
            Forensic::Unpin { key } => (|| {
                Ok(Self::Unpin {
                    key: <String as Mirror>::from_value(key).map_err(|e| e.field("key"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("unpin")),
            Forensic::Reap { title, cause } => (|| {
                Ok(Self::Reap {
                    title: <String as Mirror>::from_value(title).map_err(|e| e.field("title"))?,
                    cause: <String as Mirror>::from_value(cause).map_err(|e| e.field("cause"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("reap")),
            Forensic::Prune { names, idle_calls } => (|| {
                Ok(Self::Prune {
                    names: <Vec<String> as Mirror>::from_value(names)
                        .map_err(|e| e.field("names"))?,
                    idle_calls: <Vec<u64> as Mirror>::from_value(idle_calls)
                        .map_err(|e| e.field("idle_calls"))?,
                })
            })()
            .map_err(|e: JsonEncodeFailure| e.payload("prune")),
        })
    }
}
