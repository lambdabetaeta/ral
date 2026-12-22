//! The mirrors of a line. A row with named fields is tagged inside its object,
//! and a row that wraps another is tagged outside it, so that no decode goes
//! through serde's buffered `Content`.

use super::{
    AgentId, Authored, Birth, BirthKind, Cause, Count, CountRule, Decision, DecodeCause,
    DecodeFailure, EditAuthority, Eviction, Fields, Inherited, JobId, JsonEncodeFailure, JsonRef,
    JsonShape, Line, LocalControl, LocalPost, LocalRow, LocalSender, LocalTranscript, Mirror,
    PostId, Presentation, RawChatMessage, RawDatum, RawDisplay, RawEviction, RawFOValue,
    RawForensic, RawLinked, RawNonEmpty, RawSelected, RawSpan, RawStarted, RawStatus, Schedule,
    ScheduleOrigin, SeedKind, Serialize, ToolResult, Verb, Voice, duplicate, external, length,
    missing, on_json_stack, required_payload, shape, unknown_tag,
};

type Members<'d, 'a> = Vec<(&'d str, JsonRef<'d, 'a>)>;

/// The scope of a `?`.
fn within<T, E>(body: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    body()
}

/// A mirror behind a pointer, for a variant far larger than its siblings.
#[derive(Debug, Serialize)]
pub(crate) struct Indirect<T>(Box<T>);

impl<T: Mirror> Mirror for Indirect<T> {
    type Value = T::Value;

    fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        T::read(value).map(|raw| Self(Box::new(raw)))
    }

    fn check(&self) -> Result<(), DecodeFailure> {
        T::check(&self.0)
    }

    fn hydrate(&self) -> Self::Value {
        T::hydrate(&self.0)
    }

    fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
        T::from_value(value).map(|raw| Self(Box::new(raw)))
    }
}

/// The variant and remaining members of an object tagged by its `key` member.
fn tagged<'d, 'a>(
    value: JsonRef<'d, 'a>,
    key: &str,
    offered: &[&str],
) -> Result<(&'d str, Members<'d, 'a>), DecodeFailure> {
    let members = value
        .members()
        .ok_or_else(|| shape(value, &[JsonShape::Object]))?;
    let mut tag = None;
    let mut fields = Vec::new();
    for (name, value) in members {
        if name != key {
            fields.push((name, value));
            continue;
        }
        if tag.is_some() {
            return Err(duplicate(key));
        }
        let text = value
            .as_str()
            .ok_or_else(|| shape(value, &[JsonShape::String]).field(key))?;
        if !offered.contains(&text) {
            return Err(unknown_tag(text, offered).field(key));
        }
        tag = Some(text);
    }
    Ok((tag.ok_or_else(|| missing(key))?, fields))
}

fn no_fields(fields: &[(&str, JsonRef<'_, '_>)]) -> Result<(), DecodeFailure> {
    fields.first().map_or(Ok(()), |&(field, _)| {
        Err(DecodeFailure::new(DecodeCause::UnknownField {
            field: field.into(),
            offered: Vec::new(),
        }))
    })
}

macro_rules! read_variant {
    ($fields:ident, $variant:ident, {}) => {
        no_fields(&$fields).map(|()| Self::$variant {})
    };
    ($fields:ident, $variant:ident, { $($field:ident: $ty:ty => $presence:ident),+ }) => {
        within(|| {
            let fields = Fields::Object($fields);
            read_fields!(fields, true, Self::$variant, { $($field: $ty => $presence),+ })
        })
    };
}

macro_rules! check_fields {
    ($($field:ident),*) => {
        within(|| -> Result<(), DecodeFailure> {
            $(Mirror::check($field).map_err(|e| e.field(stringify!($field)))?;)*
            Ok(())
        })
    };
}

/// A struct mirroring a product, written as the pattern that takes it apart.
macro_rules! product {
    (
        $raw:ident<$value:ty> = [$($semantic:tt)*] {
            $($field:ident: $ty:ty),+ $(,)?
        }
    ) => {
        #[derive(Debug, Serialize)]
        pub(crate) struct $raw {
            $($field: $ty,)+
        }

        impl Mirror for $raw {
            type Value = $value;

            fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
                let fields = Fields::product(value)?;
                read_fields!(fields, true, Self, { $($field: $ty => required),+ })
            }

            fn check(&self) -> Result<(), DecodeFailure> {
                let Self { $($field),+ } = self;
                check_fields!($($field),+)
            }

            fn hydrate(&self) -> Self::Value {
                let Self { $($field),+ } = self;
                $(let $field = Mirror::hydrate($field);)+
                $($semantic)*
            }

            fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
                let $($semantic)* = value;
                Ok(Self {
                    $($field: <$ty as Mirror>::from_value($field)
                        .map_err(|e| e.field(stringify!($field)))?,)+
                })
            }
        }
    };
}

/// An enum whose variants are objects tagged by the `$key` member.
macro_rules! internal {
    (
        $raw:ident<$value:ty> tagged $key:literal {
            $(
                $tag:literal $variant:ident {
                    $($(#[$meta:meta])* $field:ident: $ty:ty => $presence:ident),* $(,)?
                } = [$($semantic:tt)*],
            )+
        }
    ) => {
        #[derive(Debug, Serialize)]
        #[serde(tag = $key)]
        pub(crate) enum $raw {
            $(
                #[serde(rename = $tag)]
                $variant { $($(#[$meta])* $field: $ty,)* },
            )+
        }

        impl Mirror for $raw {
            type Value = $value;

            fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
                on_json_stack(|| {
                    let (tag, fields) = tagged(value, $key, &[$($tag),+])?;
                    match tag {
                        $($tag => read_variant!(fields, $variant, { $($field: $ty => $presence),* })
                            .map_err(|e: DecodeFailure| e.payload(tag)),)+
                        _ => unreachable!("tagged checked the tag"),
                    }
                })
            }

            fn check(&self) -> Result<(), DecodeFailure> {
                on_json_stack(|| match self {
                    $(Self::$variant { $($field),* } => {
                        check_fields!($($field),*).map_err(|e| e.payload($tag))
                    })+
                })
            }

            fn hydrate(&self) -> Self::Value {
                on_json_stack(|| match self {
                    $(Self::$variant { $($field),* } => {
                        $(let $field = Mirror::hydrate($field);)*
                        $($semantic)*
                    })+
                })
            }

            fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
                on_json_stack(|| match value {
                    $($($semantic)* => within(|| {
                        Ok(Self::$variant {
                            $($field: <$ty as Mirror>::from_value($field)
                                .map_err(|e| e.field(stringify!($field)))?,)*
                        })
                    })
                    .map_err(|e: JsonEncodeFailure| e.payload($tag)),)+
                })
            }
        }
    };
}

/// An enum of one-payload variants, tagged outside the payload.
macro_rules! external_enum {
    (
        $raw:ident<$value:ty> {
            $($tag:literal $variant:ident($row:ident: $ty:ty) = [$($semantic:tt)*],)+
        }
    ) => {
        #[derive(Debug, Serialize)]
        pub(crate) enum $raw {
            $(
                #[serde(rename = $tag)]
                $variant($ty),
            )+
        }

        impl Mirror for $raw {
            type Value = $value;

            fn read(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
                on_json_stack(|| {
                    let (tag, payload) = external(value, &[$($tag),+])?;
                    match tag {
                        $($tag => <$ty>::read(required_payload(payload, tag)?)
                            .map(Self::$variant)
                            .map_err(|e| e.payload(tag)),)+
                        _ => unreachable!("external checked tag"),
                    }
                })
            }

            fn check(&self) -> Result<(), DecodeFailure> {
                on_json_stack(|| match self {
                    $(Self::$variant($row) => Mirror::check($row).map_err(|e| e.payload($tag)),)+
                })
            }

            fn hydrate(&self) -> Self::Value {
                on_json_stack(|| match self {
                    $(Self::$variant($row) => {
                        let $row = Mirror::hydrate($row);
                        $($semantic)*
                    })+
                })
            }

            fn from_value(value: &Self::Value) -> Result<Self, JsonEncodeFailure> {
                on_json_stack(|| match value {
                    $($($semantic)* => <$ty as Mirror>::from_value($row)
                        .map(Self::$variant)
                        .map_err(|e| e.payload($tag)),)+
                })
            }
        }
    };
}

internal! {
    RawLine<Line> tagged "kind" {
        "decision" Decision { act: Indirect<RawDecision> => required } = [Line::Decision(act)],
        "local" Local {
            agent: AgentId => required,
            rows: RawNonEmpty<RawLocalRow> => required,
        } = [Line::Local { agent, rows }],
    }
}

internal! {
    RawBirthKind<BirthKind> tagged "kind" {
        "helper" Helper {
            task: String => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            inherited: Option<RawInherited> => optional,
        } = [BirthKind::Helper { task, inherited }],
        "new" New { command: PostId => required } = [BirthKind::New { command }],
        "branch" Branch {
            command: PostId => required,
            inherited: RawInherited => required,
        } = [BirthKind::Branch { command, inherited }],
    }
}

internal! {
    RawDecision<Decision> tagged "act" {
        "found" Found {
            started: RawStarted => required,
            resumable: bool => required,
            system: String => required,
        } = [Decision::Found { started, resumable, system }],
        "birth" Birth {
            child: AgentId => required,
            actor: AgentId => required,
            started: RawStarted => required,
            kind: RawBirthKind => required,
            system: String => required,
            rows: Vec<RawPresentation> => required,
        } = [Decision::Birth(Birth { child, actor, started, kind, system, rows })],
        "message" Message {
            actor: AgentId => required,
            target: AgentId => required,
            text: String => required,
            rows: Vec<RawPresentation> => required,
        } = [Decision::Message { actor, target, text, rows }],
        "pay" Pay {
            agent: AgentId => required,
            status: RawStatus<RawFOValue> => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            report: Option<RawReport> => optional,
        } = [Decision::Pay { agent, status, report }],
        "close" Close {
            target: AgentId => required,
            closed: Vec<AgentId> => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            taken: Option<PostId> => optional,
            withdrawn: Vec<PostId> => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            report: Option<RawFailedReport> => optional,
        } = [Decision::Close { target, closed, taken, withdrawn, report }],
        "dismiss" Dismiss {
            actor: AgentId => required,
            helper: AgentId => required,
            closed: Vec<AgentId> => required,
            rows: Vec<RawPresentation> => required,
        } = [Decision::Dismiss { actor, helper, closed, rows }],
        "clear" Clear {
            owner: AgentId => required,
            command: PostId => required,
            closed: Vec<AgentId> => required,
            withdrawn: Vec<PostId> => required,
        } = [Decision::Clear { owner, command, closed, withdrawn }],
        "rebind" Rebind {
            owner: AgentId => required,
            system: String => required,
            closed: Vec<AgentId> => required,
            withdrawn: Vec<PostId> => required,
        } = [Decision::Rebind { owner, system, closed, withdrawn }],
        "fire" Fire {
            agent: AgentId => required,
            label: String => required,
            booking: u64 => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            next_unix_ms: Option<u64> => optional,
            #[serde(skip_serializing_if = "Option::is_none")]
            wakeup: Option<RawWakeup> => optional,
        } = [Decision::Fire { agent, label, booking, next_unix_ms, wakeup }],
        "stage" Stage { seeds: RawNonEmpty<RawSeed> => required } = [Decision::Stage(seeds)],
        "open" Open {
            agent: AgentId => required,
            turn: u64 => required,
            interrupted: bool => required,
            imported: Vec<PostId> => required,
            discarded: Vec<PostId> => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            reserved: Option<PostId> => optional,
            note: RawChatMessage => required,
            rows: Vec<RawPresentation> => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            report: Option<RawReport> => optional,
        } = [Decision::Open {
            agent,
            turn,
            interrupted,
            imported,
            discarded,
            reserved,
            note,
            rows,
            report
        }],
    }
}

product! {
    RawInherited<Inherited> = [Inherited { turns, evictions }] {
        turns: Vec<RawLinked>,
        evictions: Vec<RawEviction>,
    }
}

product! {
    RawReport<(AgentId, String)> = [(parent, text)] {
        parent: AgentId,
        text: String,
    }
}

product! {
    RawFailedReport<(Cause, (AgentId, String))> = [(cause, (parent, text))] {
        cause: RawDatum<Cause>,
        parent: AgentId,
        text: String,
    }
}

product! {
    RawWakeup<(ScheduleOrigin, String)> = [(origin, text)] {
        origin: ScheduleOrigin,
        text: String,
    }
}

product! {
    RawSeed<(AgentId, SeedKind, String)> = [(agent, kind, text)] {
        agent: AgentId,
        kind: SeedKind,
        text: String,
    }
}

external_enum! {
    RawPresentation<Presentation> {
        "display" Display(row: RawDisplay) = [Presentation::Display(row)],
        "forensic" Forensic(row: RawForensic) = [Presentation::Forensic(row)],
    }
}

external_enum! {
    RawLocalRow<LocalRow> {
        "control" Control(row: RawLocalControl) = [LocalRow::Control(row)],
        "transcript" Transcript(row: RawLocalTranscript) =
            [LocalRow::Authored(Authored::Transcript(row))],
        "display" Display(row: RawDisplay) =
            [LocalRow::Authored(Authored::Present(Presentation::Display(row)))],
        "forensic" Forensic(row: RawForensic) =
            [LocalRow::Authored(Authored::Present(Presentation::Forensic(row)))],
    }
}

internal! {
    RawLocalControl<LocalControl> tagged "event" {
        "job_opened" JobOpened {} = [LocalControl::JobOpened],
        "job_settled" JobSettled {
            job: JobId => required,
            stopped: bool => required,
        } = [LocalControl::JobSettled { job, stopped }],
        "posted" Posted {
            sender: RawLocalSender => required,
            text: String => required,
        } = [LocalControl::Posted(LocalPost { sender, text })],
        "taken" Taken { posts: RawNonEmpty<PostId> => required } = [LocalControl::Taken { posts }],
        "withdrawn" Withdrawn {
            posts: RawNonEmpty<PostId> => required,
        } = [LocalControl::Withdrawn { posts }],
        "scheduled" Scheduled {
            label: String => required,
            schedule: Schedule => required,
        } = [LocalControl::Scheduled { label, schedule }],
        "unscheduled" Unscheduled { label: String => required } =
            [LocalControl::Unscheduled { label }],
        "model_changed" ModelChanged { selected: RawSelected => required } =
            [LocalControl::ModelChanged { selected }],
        "window_narrowed" WindowNarrowed {
            model: String => required,
            context_window: u64 => required,
        } = [LocalControl::WindowNarrowed { model, context_window }],
    }
}

internal! {
    RawLocalSender<LocalSender> tagged "kind" {
        "human" Human {
            #[serde(skip_serializing_if = "Option::is_none")]
            preface: Option<String> => optional,
        } = [LocalSender::Human { preface }],
        "surface" Surface {} = [LocalSender::Surface],
        "command" Command { verb: Verb => required } = [LocalSender::Command(verb)],
    }
}

internal! {
    RawLocalTranscript<LocalTranscript> tagged "kind" {
        "system" System { text: String => required } = [LocalTranscript::System { text }],
        "user_prompt" UserPrompt {
            turn: u64 => required,
            text: String => required,
            voice: Voice => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            preface: Option<String> => optional,
        } = [LocalTranscript::UserPrompt { turn, text, voice, preface }],
        "steering" Steering {
            text: String => required,
            voice: Voice => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            preface: Option<String> => optional,
        } = [LocalTranscript::Steering { text, voice, preface }],
        "assistant_message" AssistantMessage {
            turn: u64 => required,
            message: RawChatMessage => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            stop_reason: Option<String> => optional,
        } = [LocalTranscript::AssistantMessage { turn, message, stop_reason }],
        "tool_dispatched" ToolDispatched { id: String => required } =
            [LocalTranscript::ToolDispatched { id }],
        "tool_result" ToolResult {
            id: String => required,
            content: String => required,
        } = [LocalTranscript::ToolResult(ToolResult { id, content })],
        "evicted" Evicted {
            span: RawSpan => required,
            #[serde(skip_serializing_if = "Option::is_none")]
            note: Option<String> => optional,
            by: EditAuthority => required,
        } = [LocalTranscript::Evicted(Eviction { span, note, by })],
        "rewound" Rewound { anchor: u64 => required } = [LocalTranscript::Rewound { anchor }],
    }
}
