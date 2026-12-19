//! Request codecs and answer validation for the exarch harness.

use crate::card::{Card, encode_card, value_to_card};
use crate::failure::{CardFailure, DecodeRefusal, NoteFailure};
use crate::record::context::ContextSurvey;
use crate::record::{Location, Memory, Span, SpanRow, TranscriptPart};
use crate::schedule::{Asked, CronSchedule, ScheduleInfo, fmt_duration, parse_duration};
use ral_core::SpawnGrant;
use ral_core::data::FOValue;
use ral_core::data::datum::{
    self, Datum, UnsignedInt, bare, carried, exact_keys, field, record_map, tag, tagged,
    unknown_tag, untag,
};
use ral_core::fact::{
    DecodeCause, DecodeFailure, Expected, Found, RegexCause, RegexFailure, ValueShape,
};
use ral_core::protocol::Marshalled;
use ral_core::ty::{Ty, Typed, closed_record};
use ral_core::{label, memoized_ty, record, variant};
use regex::Regex;
use std::path::PathBuf;
use std::time::Duration;
use strum::{IntoStaticStr, VariantArray};

pub(crate) enum Request {
    Agents(Agents),
    Schedules(Schedules),
    Pins(Pins),
    Context(Context),
    Transcript(Transcript),
}

/// The argument codec for `exarch-<class>`.
pub(crate) trait Family: Datum {
    const CLASS: &'static str;
    fn request(self) -> Request;
}

variant!(Request {
    Agents(Agents): Agents::CLASS,
    Schedules(Schedules): Schedules::CLASS,
    Pins(Pins): Pins::CLASS,
    Context(Context): Context::CLASS,
    Transcript(Transcript): Transcript::CLASS,
});

impl Request {
    /// Answer validator for this request.
    pub(crate) fn owed(&self) -> fn(&FOValue) -> Result<(), DecodeFailure> {
        match self {
            Self::Agents(Agents::List) => is::<Vec<AgentInfo>>,
            Self::Agents(Agents::Read(_)) => is::<Deposit>,
            Self::Pins(Pins::Set(_) | Pins::Clear(_)) => is::<()>,
            Self::Agents(_) => is::<Summary>,
            Self::Schedules(_) => is::<Vec<ScheduleInfo>>,
            Self::Pins(Pins::Read(_)) => is::<Option<Card>>,
            Self::Pins(Pins::List) => is::<Vec<String>>,
            Self::Context(_) => is::<Survey>,
            Self::Transcript(Transcript::Index) => is::<Vec<Indexed>>,
            Self::Transcript(Transcript::Read(_)) => is::<Vec<Material>>,
            Self::Transcript(Transcript::Grep(_)) => is::<Hits>,
        }
    }
}

fn is<T: Datum>(v: &FOValue) -> Result<(), DecodeFailure> {
    T::decode(v).map(drop)
}

// ── `exarch-agents` ──────────────────────────────────────────────────────

pub(crate) enum Agents {
    List,
    Start(Start),
    Message(Message),
    Stop(String),
    Dismiss(String),
    Reply(FOValue),
    Read(String),
}

const START: &str = "start";

variant!(Agents {
    List: "list",
    Start(Start): START,
    Message(Message): "message",
    Stop(String): "stop",
    Dismiss(String): "dismiss",
    Reply(FOValue): "reply",
    Read(String): "read",
});

impl Family for Agents {
    const CLASS: &'static str = "agents";

    fn request(self) -> Request {
        Request::Agents(self)
    }
}

/// A model's `exarch-agents` argument. The builtin marshals the parent for `start`.
pub(crate) enum Word {
    Ask(Agents),
    Spawn(Launch),
}

impl Word {
    /// # Errors
    /// The invalid field or payload, with its path.
    pub(crate) fn decode(word: &FOValue) -> Result<Self, DecodeFailure> {
        match untag(word) {
            Some((START, payload)) => datum::payload(START, payload).map(Self::Spawn),
            _ => Agents::decode(word).map(Self::Ask),
        }
    }
}

/// `` `start ``: the model's spec and its marshalled parent.
pub(crate) struct Start {
    pub(crate) spec: Spec,
    pub(crate) parent: Marshalled,
}

record!(Start {
    spec: "spec",
    parent: "parent",
});

/// The model's own spawn record: a flat record read as its grant and the rest.
pub(crate) struct Launch {
    pub(crate) grant: Grant,
    pub(crate) spec: Spec,
}

impl Datum for Launch {
    fn encode(self) -> FOValue {
        let FOValue::Map { mut entries } = self.spec.encode() else {
            unreachable!("a spec encodes to a record")
        };
        entries.push(("grant".into(), self.grant.encode()));
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        FOValue::Map { entries }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let FOValue::Map { entries } = v else {
            return Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::Map),
                found: Found::of(v),
            }));
        };
        let rest = entries.iter().filter(|(k, _)| k != "grant").cloned();
        Ok(Self {
            grant: field(v, "grant")?,
            spec: Spec::decode(&FOValue::Map {
                entries: rest.collect(),
            })?,
        })
    }
}

/// A [`Launch`] as the enquiries sees it: the grant rides in the marshalled parent.
pub(crate) struct Spec {
    pub(crate) prompt: String,
    pub(crate) name: Name,
    pub(crate) memory: Memory,
    pub(crate) model: Selection,
}

record!(Spec {
    prompt: "prompt",
    name: "name",
    memory: "type",
    model: "model",
});

/// Check that a name fits in a single tab-bar token: 1–24 ASCII letters,
/// digits, hyphens or underscores.
///
/// # Errors
/// The name that violates the tab-bar contract.
pub fn check_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name.len() <= 24
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Ok(());
    }
    Err(name.into())
}

/// An agent name validated by [`check_name`].
pub(crate) struct Name(pub(crate) String);

impl Datum for Name {
    fn encode(self) -> FOValue {
        self.0.encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let name = String::decode(v)?;
        check_name(&name).map_err(|cause| {
            DecodeFailure::new(DecodeCause::host(&DecodeRefusal::AgentName(cause)))
        })?;
        Ok(Self(name))
    }
}

variant!(Memory {
    Amnemon: "amnemon",
    Mnemon: "mnemon",
});

/// A spawn grant with host profile names spelled as bare tags.
pub(crate) struct Grant(pub(crate) SpawnGrant);

impl Datum for Grant {
    fn encode(self) -> FOValue {
        match self.0 {
            SpawnGrant::Profile(profile) => tag(&profile, None),
            grant => grant.encode(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags: Vec<_> = std::iter::once("inherit")
            .chain(crate::policy::spawn_profiles())
            .chain(["restrict"])
            .collect();
        let (label, payload) = tagged(v, &tags)?;
        match label {
            "inherit" | "restrict" => SpawnGrant::decode(v).map(Self),
            profile if crate::policy::spawn_profiles().any(|b| b == profile) => {
                bare(label, payload).map(|()| Self(SpawnGrant::Profile(profile.into())))
            }
            _ => Err(unknown_tag(label, &tags)),
        }
    }
}

/// A child's model: the spawner's own, or a role the human bound at launch.
pub(crate) enum Selection {
    Inherit,
    Role(String),
}

impl Datum for Selection {
    fn encode(self) -> FOValue {
        match self {
            Self::Inherit => tag("inherit", None),
            Self::Role(name) => tag("role", Some(name.encode())),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        const TAGS: &[&str] = &["inherit", "role"];
        let (label, payload) = tagged(v, TAGS)?;
        match label {
            "inherit" => bare(label, payload).map(|()| Self::Inherit),
            "role" => {
                let name: String = datum::payload(label, payload)?;
                if name.is_empty() {
                    return Err(DecodeFailure::new(DecodeCause::host(
                        &DecodeRefusal::EmptyProviderRole,
                    ))
                    .payload(label));
                }
                Ok(Self::Role(name))
            }
            _ => Err(unknown_tag(label, TAGS)),
        }
    }
}

pub(crate) struct Message {
    pub(crate) to: String,
    pub(crate) text: String,
}

record!(Message {
    to: "to",
    text: "text",
});

/// What `` `read `` fetches: a descendant's name and the value it replied.
pub(crate) struct Deposit {
    pub(crate) name: String,
    pub(crate) reply: FOValue,
}

record!(Deposit {
    name: "name",
    reply: "reply",
});

/// Agent counts after an enquiry other than `list` or `read`.
pub struct Summary {
    /// Other live agents in the caller's tree.
    pub live: usize,
    /// Direct children holding a reply; reading does not consume it.
    pub replied: usize,
}

impl Datum for Summary {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("live".into(), UnsignedInt(self.live).encode()),
            ("replied".into(), UnsignedInt(self.replied).encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["live", "replied"])?;
        Ok(Self {
            live: field::<UnsignedInt<_>>(v, "live")?.0,
            replied: field::<UnsignedInt<_>>(v, "replied")?.0,
        })
    }
}

/// One live agent, for the `exarch-agents` listing.
pub struct AgentInfo {
    pub name: String,
    pub spawner: Spawner,
    pub log_dir: PathBuf,
    pub elapsed: Duration,
    pub state: RosterState,
    /// How long it has been parked; zero while busy.
    pub idle: Duration,
}

impl Datum for AgentInfo {
    fn encode(self) -> FOValue {
        FOValue::Map {
            entries: vec![
                ("name".into(), self.name.encode()),
                ("spawner".into(), self.spawner.encode()),
                ("state".into(), self.state.encode()),
                ("idle-s".into(), UnsignedInt(self.idle.as_secs()).encode()),
                (
                    "elapsed-s".into(),
                    UnsignedInt(self.elapsed.as_secs()).encode(),
                ),
                (
                    "log-dir".into(),
                    ral_core::path::shown(&self.log_dir).encode(),
                ),
            ]
            .into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(
            v,
            &["name", "spawner", "state", "idle-s", "elapsed-s", "log-dir"],
        )?;
        Ok(Self {
            name: field(v, "name")?,
            spawner: field(v, "spawner")?,
            state: field(v, "state")?,
            idle: Duration::from_secs(field::<UnsignedInt<_>>(v, "idle-s")?.0),
            elapsed: Duration::from_secs(field::<UnsignedInt<_>>(v, "elapsed-s")?.0),
            log_dir: field::<String>(v, "log-dir")?.into(),
        })
    }
}

/// Who started a listed agent.
pub enum Spawner {
    Human,
    Agent(String),
}

variant!(Spawner {
    Human: "human",
    Agent(String): "agent",
});

/// Roster state derived from an agent's rest, deposit and children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RosterState {
    /// Working: not parked for a message.
    Busy,
    /// Working only in the sense of holding for a busy child of its own.
    WaitingOnAgents,
    /// Parked holding a reply its spawner has yet to fetch.
    Replied,
    /// Parked with no reply — a child a human is talking to.
    Waiting,
}

label!(RosterState);

// ── `exarch-schedules` ───────────────────────────────────────────────────

pub(crate) enum Schedules {
    List,
    Add(Add),
    Remove(String),
}

variant!(Schedules { List: "list", Add(Add): "add", Remove(String): "remove" });

impl Family for Schedules {
    const CLASS: &'static str = "schedules";

    fn request(self) -> Request {
        Request::Schedules(self)
    }
}

pub(crate) struct Add {
    pub(crate) trigger: Asked,
    pub(crate) label: String,
    pub(crate) prompt: String,
}

record!(Add {
    trigger: "trigger",
    label: "label",
    prompt: "prompt",
});

impl Datum for Asked {
    fn encode(self) -> FOValue {
        match self {
            Self::Cron { expr, .. } => tag("cron", Some(expr.encode())),
            Self::After(delay) => tag("after", Some(fmt_duration(delay).encode())),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        const TAGS: &[&str] = &["cron", "after"];
        let (label, payload) = tagged(v, TAGS)?;
        match label {
            "cron" => {
                let expr: String = datum::payload(label, payload)?;
                let schedule = CronSchedule::parse(&expr).map_err(|cause| {
                    DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Cron(cause)))
                        .payload(label)
                })?;
                Ok(Self::Cron { schedule, expr })
            }
            "after" => {
                let delay: String = datum::payload(label, payload)?;
                parse_duration(&delay).map(Self::After).map_err(|cause| {
                    DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Duration(cause)))
                        .payload(label)
                })
            }
            _ => Err(unknown_tag(label, TAGS)),
        }
    }
}

impl Typed for ScheduleInfo {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("label", Ty::string()),
            ("trigger", Ty::string()),
            ("next-s", Ty::int()),
            ("fires", Ty::int()),
        ]))
    }
}

impl Datum for ScheduleInfo {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("label".into(), self.label.encode()),
            ("trigger".into(), self.trigger.encode()),
            ("next-s".into(), UnsignedInt(self.next_s).encode()),
            ("fires".into(), UnsignedInt(self.fires).encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["label", "trigger", "next-s", "fires"])?;
        Ok(Self {
            label: field(v, "label")?,
            trigger: field(v, "trigger")?,
            next_s: field::<UnsignedInt<_>>(v, "next-s")?.0,
            fires: field::<UnsignedInt<_>>(v, "fires")?.0,
        })
    }
}

// ── `exarch-pins` ────────────────────────────────────────────────────────

pub(crate) enum Pins {
    Set(Pin),
    Clear(String),
    Read(String),
    List,
}

variant!(Pins { Set(Pin): "set", Clear(String): "clear", Read(String): "read", List: "list" });

impl Family for Pins {
    const CLASS: &'static str = "pins";

    fn request(self) -> Request {
        Request::Pins(self)
    }
}

pub(crate) struct Pin {
    pub(crate) key: String,
    pub(crate) body: Card,
}

record!(Pin {
    key: "key",
    body: "body",
});

impl Datum for Card {
    fn encode(self) -> FOValue {
        encode_card(&self)
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let card = value_to_card(v).ok_or_else(|| {
            DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Card(
                CardFailure::NotCard(Found::of(v)),
            )))
        })?;
        if card.marks().is_empty() {
            return Err(DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Card(
                CardFailure::Empty,
            ))));
        }
        Ok(card)
    }
}

// ── `exarch-context` ─────────────────────────────────────────────────────

pub(crate) enum Context {
    Survey,
    Evict(Evict),
}

variant!(Context { Survey: "survey", Evict(Evict): "evict" });

impl Family for Context {
    const CLASS: &'static str = "context";

    fn request(self) -> Request {
        Request::Context(self)
    }
}

/// An inclusive span and the note retained in its place.
pub(crate) struct Evict {
    pub(crate) span: Span,
    pub(crate) note: Note,
}

impl Typed for Evict {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("from", Ty::int()),
            ("to", Ty::int()),
            ("note", Note::ty())
        ]))
    }
}

impl Datum for Evict {
    fn encode(self) -> FOValue {
        FOValue::Map {
            entries: vec![
                ("from".into(), UnsignedInt(self.span.from()).encode()),
                ("note".into(), self.note.encode()),
                ("to".into(), UnsignedInt(self.span.to()).encode()),
            ]
            .into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to", "note"])?;
        Ok(Self {
            span: span_fields(v)?,
            note: field(v, "note")?,
        })
    }
}

/// A nonempty single-line eviction note, at most 240 bytes.
pub(crate) struct Note(pub(crate) String);

impl Note {
    const CAP: usize = 240;
}

impl Typed for Note {
    fn ty() -> Ty {
        Ty::string()
    }
}

impl Datum for Note {
    fn encode(self) -> FOValue {
        self.0.encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let note = String::decode(v)?;
        let cause = if note.is_empty() {
            Some(NoteFailure::Empty)
        } else if note.len() > Self::CAP {
            Some(NoteFailure::TooLong {
                bytes: note.len().into(),
                limit: Self::CAP.into(),
            })
        } else if note.contains(['\n', '\r']) {
            Some(NoteFailure::Multiline)
        } else {
            None
        };
        if let Some(cause) = cause {
            return Err(DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Note(
                cause,
            ))));
        }
        Ok(Self(note))
    }
}

/// Survey rows and their total serialized size.
pub(crate) struct Survey {
    pub(crate) rows: Vec<Row>,
    pub(crate) total_bytes: UnsignedInt<usize>,
}

record!(typed Survey {
    rows: "rows",
    total_bytes: "total-bytes",
});

/// One item, turn or eviction, by its span.
pub(crate) struct Row {
    pub(crate) from: UnsignedInt<u64>,
    pub(crate) to: UnsignedInt<u64>,
    pub(crate) role: String,
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) bytes: UnsignedInt<usize>,
}

record!(typed Row {
    from: "from",
    to: "to",
    role: "role",
    kind: "kind",
    label: "label",
    bytes: "bytes",
});

impl From<ContextSurvey> for Survey {
    fn from(survey: ContextSurvey) -> Self {
        Self {
            rows: survey.rows.iter().map(Row::from).collect(),
            total_bytes: UnsignedInt(survey.total_bytes),
        }
    }
}

impl From<&SpanRow> for Row {
    fn from(row: &SpanRow) -> Self {
        Self {
            from: UnsignedInt(row.span.from()),
            to: UnsignedInt(row.span.to()),
            role: row.role.as_str().into(),
            kind: row.kind.as_str().into(),
            label: row.label.clone(),
            bytes: UnsignedInt(row.bytes),
        }
    }
}

// ── `exarch-transcript` ──────────────────────────────────────────────────

pub(crate) enum Transcript {
    Index,
    Read(Reading),
    Grep(Grep),
}

variant!(Transcript { Index: "index", Read(Reading): "read", Grep(Grep): "grep" });

impl Family for Transcript {
    const CLASS: &'static str = "transcript";

    fn request(self) -> Request {
        Request::Transcript(self)
    }
}

pub(crate) struct Reading {
    pub(crate) turns: Vec<u64>,
}

impl Typed for Reading {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[("turns", Ty::list(Ty::int()))]))
    }
}

impl Datum for Reading {
    fn encode(self) -> FOValue {
        record_map(vec![("turns".into(), encode_turn_ids(self.turns))])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["turns"])?;
        Ok(Self {
            turns: turn_ids(field(v, "turns")?),
        })
    }
}

fn encode_turn_ids(turns: Vec<u64>) -> FOValue {
    FOValue::List {
        items: turns
            .into_iter()
            .map(|id| UnsignedInt(id).encode())
            .collect(),
    }
}

fn turn_ids(turns: Vec<UnsignedInt<u64>>) -> Vec<u64> {
    turns.into_iter().map(|id| id.0).collect()
}

/// Which turns a `` `grep `` covers.
pub(crate) enum Turns {
    All,
    Only(Vec<u64>),
}

impl Typed for Turns {
    fn ty() -> Ty {
        memoized_ty!(ral_core::ty::closed_variant(&[
            ("all", Ty::unit()),
            ("only", Ty::list(Ty::int())),
        ]))
    }
}

impl Datum for Turns {
    fn encode(self) -> FOValue {
        match self {
            Self::All => tag("all", None),
            Self::Only(turns) => tag("only", Some(encode_turn_ids(turns))),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        const TAGS: &[&str] = &["all", "only"];
        let (label, payload) = tagged(v, TAGS)?;
        match label {
            "all" => bare(label, payload).map(|()| Self::All),
            "only" => datum::payload(label, payload).map(|turns| Self::Only(turn_ids(turns))),
            _ => Err(unknown_tag(label, TAGS)),
        }
    }
}

impl Turns {
    pub(crate) fn only(&self) -> Option<&[u64]> {
        match self {
            Self::All => None,
            Self::Only(turns) => Some(turns),
        }
    }
}

/// A Rust regex over the transcript's text, narrowed to `` `only turns ``.
pub(crate) struct Grep {
    pub(crate) pattern: Regex,
    pub(crate) turns: Turns,
}

impl Datum for Grep {
    fn encode(self) -> FOValue {
        FOValue::Map {
            entries: vec![
                ("pattern".into(), self.pattern.as_str().to_string().encode()),
                ("turns".into(), self.turns.encode()),
            ]
            .into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["pattern", "turns"])?;
        let pattern: String = field(v, "pattern")?;
        Ok(Self {
            pattern: Regex::new(&pattern).map_err(|e| {
                let cause = match e {
                    regex::Error::Syntax(detail) => RegexCause::Syntax(detail),
                    regex::Error::CompiledTooBig(limit) => RegexCause::CompiledTooBig(limit.into()),
                    other => RegexCause::Unclassified(other.to_string()),
                };
                DecodeFailure::new(DecodeCause::Regex(RegexFailure { pattern, cause }))
                    .field("pattern")
            })?,
            turns: field(v, "turns")?,
        })
    }
}

/// One row of `` `index ``: a survey's row, and where the item is.
pub(crate) struct Indexed {
    pub(crate) from: UnsignedInt<u64>,
    pub(crate) to: UnsignedInt<u64>,
    pub(crate) role: String,
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) bytes: UnsignedInt<usize>,
    pub(crate) location: Location,
}

record!(Indexed {
    from: "from",
    to: "to",
    role: "role",
    kind: "kind",
    label: "label",
    bytes: "bytes",
    location: "location",
});

impl From<SpanRow> for Indexed {
    fn from(row: SpanRow) -> Self {
        let Row {
            from,
            to,
            role,
            kind,
            label,
            bytes,
        } = Row::from(&row);
        Self {
            from,
            to,
            role,
            kind,
            label,
            bytes,
            location: row.location,
        }
    }
}

/// `[from: Int, to: Int]`, as every span reads at the surface.
impl Datum for Span {
    fn encode(self) -> FOValue {
        FOValue::Map {
            entries: vec![
                ("from".into(), UnsignedInt(self.from()).encode()),
                ("to".into(), UnsignedInt(self.to()).encode()),
            ]
            .into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to"])?;
        span_fields(v)
    }
}

fn span_fields(v: &FOValue) -> Result<Span, DecodeFailure> {
    Span::new(
        field::<UnsignedInt<_>>(v, "from")?.0,
        field::<UnsignedInt<_>>(v, "to")?.0,
    )
    .map_err(|e| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::TurnSpan(e))))
}

/// `` `resident ``, `` `evicted [from: Int, to: Int] `` naming the smallest
/// later eviction over the item, or `` `withdrawn ``.
impl Datum for Location {
    fn encode(self) -> FOValue {
        match self {
            Self::Evicted(span) => tag("evicted", Some(span.encode())),
            location => tag(location.as_str(), None),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        const TAGS: &[&str] = &["resident", "withdrawn", "evicted"];
        let (label, payload) = tagged(v, TAGS)?;
        match label {
            "resident" => bare(label, payload).map(|()| Self::Resident),
            "withdrawn" => bare(label, payload).map(|()| Self::Withdrawn),
            "evicted" => datum::payload(label, payload).map(Self::Evicted),
            _ => Err(unknown_tag(label, TAGS)),
        }
    }
}

/// `` `grep ``'s hits, and how many there were in all.
pub(crate) struct Hits {
    pub(crate) hits: Vec<Hit>,
    pub(crate) total: UnsignedInt<usize>,
}

record!(Hits {
    hits: "hits",
    total: "total",
});

/// One matching line, naming the item it lies in by `(from, to, kind)`.
pub(crate) struct Hit {
    pub(crate) from: UnsignedInt<u64>,
    pub(crate) to: UnsignedInt<u64>,
    pub(crate) kind: String,
    pub(crate) role: String,
    pub(crate) line: UnsignedInt<usize>,
    pub(crate) text: String,
}

record!(Hit {
    from: "from",
    to: "to",
    kind: "kind",
    role: "role",
    line: "line",
    text: "text",
});

impl From<crate::record::GrepAnswer> for Hits {
    fn from(answer: crate::record::GrepAnswer) -> Self {
        Self {
            hits: answer
                .hits
                .into_iter()
                .map(|hit| Hit {
                    from: UnsignedInt(hit.span.from()),
                    to: UnsignedInt(hit.span.to()),
                    kind: hit.kind.as_str().into(),
                    role: crate::record::role_label(&hit.role).into(),
                    line: UnsignedInt(hit.line),
                    text: hit.text,
                })
                .collect(),
            total: UnsignedInt(answer.total),
        }
    }
}

/// One turn a `` `read `` named, its messages narrowed to variant parts.
pub(crate) struct Material {
    pub(crate) turn: UnsignedInt<u64>,
    pub(crate) role: String,
    pub(crate) messages: Vec<Said>,
}

record!(Material {
    turn: "turn",
    role: "role",
    messages: "messages",
});

pub(crate) struct Said {
    pub(crate) role: Bare,
    pub(crate) parts: Vec<TranscriptPart>,
}

record!(Said {
    role: "role",
    parts: "parts",
});

impl From<crate::record::TranscriptTurn> for Material {
    fn from(read: crate::record::TranscriptTurn) -> Self {
        Self {
            turn: UnsignedInt(read.turn),
            role: read.role.as_str().into(),
            messages: read
                .messages
                .into_iter()
                .map(|message| Said {
                    role: Bare(crate::record::role_label(&message.role).into()),
                    parts: message.parts,
                })
                .collect(),
        }
    }
}

/// A bare tag whose alphabet is the record's, not this vocabulary's.
pub(crate) struct Bare(pub(crate) String);

impl Datum for Bare {
    fn encode(self) -> FOValue {
        tag(&self.0, None)
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let (label, payload) = untag(v).ok_or_else(|| {
            DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::Variant),
                found: Found::of(v),
            })
        })?;
        bare(label, payload).map(|()| Self(label.into()))
    }
}

impl Datum for TranscriptPart {
    fn encode(self) -> FOValue {
        let (label, entries) = match self {
            Self::Text(content) => ("text", vec![("content", content.encode())]),
            Self::Program { tool, source, keys } => (
                "program",
                vec![
                    ("tool", tool.encode()),
                    ("source", source.encode()),
                    ("keys", keys.encode()),
                ],
            ),
            Self::Result(content) => ("result", vec![("content", content.encode())]),
            Self::Reasoning(content) => ("reasoning", vec![("content", content.encode())]),
            Self::Binary {
                content_type,
                name,
                bytes,
            } => (
                "binary",
                vec![
                    ("content-type", content_type.encode()),
                    ("name", name.encode()),
                    ("bytes", UnsignedInt(bytes).encode()),
                ],
            ),
            Self::Custom { provider, model } => (
                "custom",
                vec![("provider", provider.encode()), ("model", model.encode())],
            ),
        };
        let entries = entries.into_iter().map(|(k, v)| (k.into(), v)).collect();
        tag(label, Some(FOValue::Map { entries }))
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        const TAGS: &[&str] = &["text", "program", "result", "reasoning", "binary", "custom"];
        let (label, payload) = tagged(v, TAGS)?;
        if !TAGS.contains(&label) {
            return Err(unknown_tag(label, TAGS));
        }
        let r = carried(label, payload)?;
        (|| match label {
            "text" | "result" | "reasoning" => {
                exact_keys(r, &["content"])?;
                let content = field(r, "content")?;
                Ok(match label {
                    "text" => Self::Text(content),
                    "result" => Self::Result(content),
                    _ => Self::Reasoning(content),
                })
            }
            "program" => {
                exact_keys(r, &["tool", "source", "keys"])?;
                Ok(Self::Program {
                    tool: field(r, "tool")?,
                    source: field(r, "source")?,
                    keys: field(r, "keys")?,
                })
            }
            "binary" => {
                exact_keys(r, &["content-type", "name", "bytes"])?;
                Ok(Self::Binary {
                    content_type: field(r, "content-type")?,
                    name: field(r, "name")?,
                    bytes: field::<UnsignedInt<_>>(r, "bytes")?.0,
                })
            }
            "custom" => {
                exact_keys(r, &["provider", "model"])?;
                Ok(Self::Custom {
                    provider: field(r, "provider")?,
                    model: field(r, "model")?,
                })
            }
            _ => Err(unknown_tag(label, TAGS)),
        })()
        .map_err(|why: DecodeFailure| why.payload(label))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::environ::EnvVars;

    fn round_trips(requests: impl IntoIterator<Item = Request>) {
        for request in requests {
            let wire = request.encode();
            let back = Request::decode(&wire).unwrap_or_else(|why| panic!("{why}: {wire:?}"));
            assert_eq!(back.encode(), wire);
        }
    }

    fn launch(memory: Memory, model: Selection) -> Launch {
        Launch {
            grant: Grant(SpawnGrant::Inherit),
            spec: Spec {
                prompt: "go".into(),
                name: Name("scout".into()),
                memory,
                model,
            },
        }
    }

    fn spec(memory: Memory, model: Selection) -> Spec {
        launch(memory, model).spec
    }

    fn restriction() -> FOValue {
        FOValue::Map {
            entries: vec![("net".into(), tag("offline", None))].into(),
        }
    }

    #[test]
    fn every_agents_tag_round_trips() {
        let parent = ral_core::HostSurface::default()
            .shell(
                ral_core::io::terminal::TerminalState::default(),
                ral_core::test_helper::process_cwd(),
            )
            .expect("a test host resolves its baseline")
            .marshal(&SpawnGrant::Inherit);
        let start = |spec, parent| Request::Agents(Agents::Start(Start { spec, parent }));
        round_trips([
            Request::Agents(Agents::List),
            start(spec(Memory::Amnemon, Selection::Inherit), parent.clone()),
            start(
                spec(Memory::Mnemon, Selection::Role("other-model".into())),
                parent,
            ),
            Request::Agents(Agents::Message(Message {
                to: "parent".into(),
                text: "hi".into(),
            })),
            Request::Agents(Agents::Stop("scout".into())),
            Request::Agents(Agents::Dismiss("scout".into())),
            Request::Agents(Agents::Reply(FOValue::Unit)),
            Request::Agents(Agents::Reply(restriction())),
            Request::Agents(Agents::Read("scout".into())),
        ]);
    }

    #[test]
    fn an_absent_or_unit_reply_payload_is_unit() {
        for payload in [None, Some(FOValue::Unit)] {
            let word = tag("reply", payload);
            assert!(matches!(
                Word::decode(&word),
                Ok(Word::Ask(Agents::Reply(FOValue::Unit)))
            ));
            let reply = Agents::decode(&word).unwrap_or_else(|why| panic!("{why}"));
            assert_eq!(reply.encode(), tag("reply", None));
        }
    }

    #[test]
    fn non_unit_agent_requests_still_require_their_payloads() {
        for label in ["start", "message", "stop", "dismiss", "read"] {
            for payload in [None, Some(FOValue::Unit)] {
                let Err(why) = Agents::decode(&tag(label, payload)) else {
                    panic!("{label} requires a payload");
                };
                assert_eq!(
                    why,
                    DecodeFailure::new(DecodeCause::MissingPayload(label.into()))
                );
            }
        }
    }

    #[test]
    fn every_schedules_tag_round_trips() {
        let add = |trigger| {
            Request::Schedules(Schedules::Add(Add {
                trigger,
                label: "nightly".into(),
                prompt: "wake".into(),
            }))
        };
        let expr = "0 9 * * 1-5";
        round_trips([
            Request::Schedules(Schedules::List),
            add(Asked::After(parse_duration("2h").unwrap())),
            add(Asked::Cron {
                schedule: CronSchedule::parse(expr).unwrap(),
                expr: expr.into(),
            }),
            Request::Schedules(Schedules::Remove("nightly".into())),
        ]);
    }

    #[test]
    fn the_harness_only_at_trigger_has_no_wire_spelling() {
        let at = tag("at", Some(jiff::Timestamp::now().to_string().encode()));
        assert!(Asked::decode(&at).is_err());
    }

    #[test]
    fn every_pins_tag_round_trips() {
        let body = tag(
            "text",
            Some(FOValue::Map {
                entries: vec![(
                    "spans".into(),
                    FOValue::List {
                        items: vec![FOValue::Map {
                            entries: vec![("text".into(), "hi".to_string().encode())].into(),
                        }]
                        .into(),
                    },
                )]
                .into(),
            }),
        );
        round_trips([
            Request::Pins(Pins::Set(Pin {
                key: "tasks".into(),
                body: Card::decode(&body).unwrap(),
            })),
            Request::Pins(Pins::Clear("tasks".into())),
            Request::Pins(Pins::Read("tasks".into())),
            Request::Pins(Pins::List),
        ]);
    }

    #[test]
    fn every_request_owes_the_answer_of_its_own_shape() {
        let text = |t: &str| t.to_string();
        let agent = AgentInfo {
            name: text("scout"),
            spawner: Spawner::Human,
            log_dir: PathBuf::from("/log"),
            elapsed: Duration::from_secs(3),
            state: RosterState::Busy,
            idle: Duration::ZERO,
        };
        let summary = Summary {
            live: 1,
            replied: 0,
        };
        let schedule = ScheduleInfo {
            label: text("nightly"),
            trigger: text("after 2h"),
            next_s: 7,
            fires: 0,
        };
        let card = Card(vec![crate::card::Mark::Text {
            spans: vec![crate::card::Span::plain("hi")],
        }]);
        let evict = || Evict {
            span: Span::new(1, 3).unwrap(),
            note: Note("n".into()),
        };
        let row = || Row {
            from: UnsignedInt(1),
            to: UnsignedInt(1),
            role: text("user"),
            kind: text("turn"),
            label: text("l"),
            bytes: UnsignedInt(2),
        };
        let indexed = Indexed {
            from: UnsignedInt(1),
            to: UnsignedInt(1),
            role: text("user"),
            kind: text("turn"),
            label: text("l"),
            bytes: UnsignedInt(2),
            location: Location::Resident,
        };
        let material = Material {
            turn: UnsignedInt(1),
            role: text("user"),
            messages: vec![Said {
                role: Bare(text("user")),
                parts: vec![TranscriptPart::Text(text("x"))],
            }],
        };
        let hits = Hits {
            hits: vec![Hit {
                from: UnsignedInt(1),
                to: UnsignedInt(1),
                kind: text("turn"),
                role: text("user"),
                line: UnsignedInt(1),
                text: text("x"),
            }],
            total: UnsignedInt(1),
        };
        let survey = || Survey {
            rows: vec![row()],
            total_bytes: UnsignedInt(2),
        };
        let table = [
            (Request::Agents(Agents::List), vec![agent].encode()),
            (
                Request::Agents(Agents::Read(text("scout"))),
                Deposit {
                    name: text("scout"),
                    reply: FOValue::Unit,
                }
                .encode(),
            ),
            (
                Request::Agents(Agents::Stop(text("scout"))),
                summary.encode(),
            ),
            (Request::Schedules(Schedules::List), vec![schedule].encode()),
            (Request::Pins(Pins::Clear(text("k"))), FOValue::Unit),
            (Request::Pins(Pins::Read(text("k"))), tag("none", None)),
            (
                Request::Pins(Pins::Read(text("k"))),
                tag("some", Some(card.encode())),
            ),
            (Request::Pins(Pins::List), vec![text("k")].encode()),
            (Request::Context(Context::Survey), survey().encode()),
            (Request::Context(Context::Evict(evict())), survey().encode()),
            (
                Request::Transcript(Transcript::Index),
                vec![indexed].encode(),
            ),
            (
                Request::Transcript(Transcript::Read(Reading { turns: vec![1] })),
                vec![material].encode(),
            ),
            (
                Request::Transcript(Transcript::Grep(Grep {
                    pattern: Regex::new("x|y").unwrap(),
                    turns: Turns::All,
                })),
                hits.encode(),
            ),
        ];
        for (request, answer) in table {
            let owed = request.owed();
            assert_eq!(owed(&answer), Ok(()), "{answer:?}");
            for foil in [
                FOValue::Int { value: 1 },
                FOValue::Map {
                    entries: vec![].into(),
                },
            ] {
                assert!(owed(&foil).is_err(), "{foil:?}");
            }
        }
    }

    #[test]
    fn transcript_turns_and_binary_sizes_use_written_ints() {
        let turns = vec![1_i64, 2].encode();
        let reading = Reading { turns: vec![1, 2] }.encode();
        let only = Turns::Only(vec![1, 2]).encode();
        assert_eq!(reading.field("turns"), Some(&turns));
        assert_eq!(only, tag("only", Some(turns)));
        assert_eq!(Reading::decode(&reading).unwrap().turns, [1, 2]);
        assert_eq!(
            Turns::decode(&only).unwrap().only(),
            Some([1_u64, 2].as_slice())
        );

        let part = TranscriptPart::Binary {
            content_type: "image/png".into(),
            name: "image".into(),
            bytes: 23,
        }
        .encode();
        let Some(("binary", Some(record))) = untag(&part) else {
            panic!("expected binary transcript part");
        };
        assert_eq!(record.field("bytes"), Some(&23_i64.encode()));
        assert!(matches!(
            TranscriptPart::decode(&part),
            Ok(TranscriptPart::Binary { bytes: 23, .. })
        ));
    }

    #[test]
    fn every_transcript_tag_round_trips() {
        round_trips([
            Request::Transcript(Transcript::Index),
            Request::Transcript(Transcript::Read(Reading { turns: vec![1, 2] })),
            Request::Transcript(Transcript::Grep(Grep {
                pattern: Regex::new("first (prompt|answer)").unwrap(),
                turns: Turns::All,
            })),
            Request::Transcript(Transcript::Grep(Grep {
                pattern: Regex::new("first|second").unwrap(),
                turns: Turns::Only(vec![2]),
            })),
        ]);
    }

    #[test]
    fn a_models_start_word_is_the_spec_awaiting_its_parent() {
        let launch = launch(Memory::Amnemon, Selection::Inherit).encode();
        assert!(matches!(
            Word::decode(&tag("start", Some(launch))),
            Ok(Word::Spawn(_))
        ));
        assert!(matches!(
            Word::decode(&tag("list", None)),
            Ok(Word::Ask(Agents::List))
        ));
    }

    fn bare_grant_tags() -> impl Iterator<Item = &'static str> {
        std::iter::once("inherit").chain(crate::policy::spawn_profiles())
    }

    #[test]
    fn a_grant_admits_every_bare_tag() {
        for label in bare_grant_tags() {
            let grant = Grant::decode(&tag(label, None))
                .unwrap_or_else(|e| panic!("must admit `{label}: {e}"));
            let read_back = match (&grant.0, label) {
                (SpawnGrant::Inherit, "inherit") => true,
                (SpawnGrant::Profile(profile), _) => profile == label,
                _ => false,
            };
            assert!(read_back, "`{label} must read back as its own grant");
        }
    }

    #[test]
    fn a_grant_reads_a_restrict_record() {
        let grant = Grant::decode(&tag("restrict", Some(restriction())))
            .unwrap_or_else(|e| panic!("must admit `restrict: {e}"));
        let SpawnGrant::Restrict(record) = grant.0 else {
            panic!("`restrict must read as a restriction");
        };
        assert_eq!(
            record.encode(),
            restriction(),
            "the record must cross unchanged"
        );
    }

    #[test]
    fn a_grant_refuses_a_restriction_that_is_not_a_record() {
        let Err(why) = Grant::decode(&tag(
            "restrict",
            Some(FOValue::String {
                value: "everything".into(),
            }),
        )) else {
            panic!("a `restrict carrying no record is no grant");
        };
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Record(
                    ["exec", "fs", "net", "gpu", "editor", "shell"]
                        .map(Into::into)
                        .into()
                ),
                found: Found::of(&"everything".to_string().encode()),
            })
            .payload("restrict")
        );
    }

    #[test]
    fn a_grant_admits_profiles_only_as_spawnable_bare_tags() {
        for label in ["profile", "dangerous", "minimal"] {
            let Err(why) = Grant::decode(&tag(label, Some("confined".to_owned().encode()))) else {
                panic!("`{label} is not a spawn profile");
            };
            assert_eq!(
                why,
                unknown_tag(
                    label,
                    &bare_grant_tags().chain(["restrict"]).collect::<Vec<_>>()
                )
            );
        }
        let Err(why) = Grant::decode(&tag("confined", Some(1_i64.encode()))) else {
            panic!("`confined takes no payload");
        };
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::UnexpectedPayload {
                tag: "confined".into(),
                found: Found::Int(1),
            })
        );
        let Err(why) = Grant::decode(&tag("restrict", None)) else {
            panic!("`restrict requires a payload");
        };
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::MissingPayload("restrict".into()))
        );
    }

    #[test]
    fn every_grant_profile_resolves_to_a_bake_in_profile() {
        let cwd = ral_core::path::CwdPath::new(std::env::current_dir().unwrap()).unwrap();
        let resolver = ral_core::authority::grant::freeze::GrantResolver::at(EnvVars::new(), cwd)
            .with_scratch(Some(std::env::temp_dir().to_string_lossy()));
        for label in crate::policy::spawn_profiles() {
            crate::policy::resolve_profile(label, &resolver)
                .unwrap_or_else(|e| panic!("grant `{label} must name a bake-in profile: {e}"));
        }
        use strum::VariantArray as _;

        let err = crate::policy::resolve_profile("bogus", &resolver)
            .expect_err("an unknown profile must be refused");
        let offered: Vec<String> = crate::policy::Profile::VARIANTS
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            err.reason,
            ral_core::fact::Reason::host(&crate::failure::ExarchFailure::Policy(
                crate::failure::PolicyFailure::UnknownProfile {
                    name: "bogus".into(),
                    offered: offered.clone(),
                },
            ))
        );
        assert!(
            crate::policy::spawn_profiles()
                .all(|label| offered.iter().any(|offered| offered == label))
        );
    }

    fn evict_with(entries: &[(&str, FOValue)]) -> Result<Context, DecodeFailure> {
        let entries = entries
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect();
        Context::decode(&tag("evict", Some(FOValue::Map { entries })))
    }

    #[test]
    fn an_eviction_without_a_note_or_by_turns_is_refused() {
        let int = |value| FOValue::Int { value };
        let Err(why) = evict_with(&[("from", int(1)), ("to", int(2))]) else {
            panic!("an eviction must carry its note");
        };
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::MissingField("note".into())).payload("evict")
        );
        let turns = FOValue::List {
            items: vec![int(1), int(2)].into(),
        };
        let note = "the parser is fixed".to_string().encode();
        assert!(
            evict_with(&[("turns", turns), ("note", note)]).is_err(),
            "a run is named by from and to, not by a list of turns"
        );
    }

    #[test]
    fn an_index_row_encodes_its_span_and_holder() {
        let row = Indexed::from(SpanRow {
            span: Span::single(3),
            role: crate::record::Role::User,
            kind: crate::record::ItemKind::Turn(crate::record::TurnKind::Own),
            label: "first".into(),
            bytes: 7,
            location: Location::Evicted(Span::new(3, 4).unwrap()),
        })
        .encode();
        let int = |value| FOValue::Int { value };
        assert_eq!(row.field("from"), Some(&int(3)));
        assert_eq!(row.field("to"), Some(&int(3)));
        assert_eq!(
            row.field("location"),
            Some(&tag(
                "evicted",
                Some(FOValue::Map {
                    entries: vec![("from".into(), int(3)), ("to".into(), int(4))].into()
                })
            ))
        );
        let [back] = <[Indexed; 1]>::try_from(
            Vec::<Indexed>::decode(&FOValue::List {
                items: vec![row.clone()].into(),
            })
            .unwrap(),
        )
        .unwrap_or_else(|_| panic!("one row in, one row out"));
        assert_eq!(back.encode(), row);
    }

    #[test]
    fn transcript_index_matches_the_context_guide_example() {
        use crate::record::{AgentId, AgentLog, EditAuthority, Voice};
        use genai::chat::ChatMessage;

        let mut log = AgentLog::for_test(AgentId::new(0), "m").unwrap().0;
        for _ in 0..30 {
            log.import_note(ChatMessage::user("earlier")).unwrap();
        }
        let label = "Reject duplicate flags in parse_options";
        let mut prompt = format!("{label}\n");
        let bytes = serde_json::to_vec(&ChatMessage::user(prompt.clone()))
            .unwrap()
            .len();
        prompt.push_str(&"x".repeat(1208 - bytes));
        for (prompt, answer) in [
            (prompt, "fixed"),
            ("check".into(), "checked"),
            ("review".into(), "reviewed"),
        ] {
            log.append_user(prompt, None, Voice::Human, None).unwrap();
            log.append_assistant(ChatMessage::assistant(answer), vec![], None)
                .unwrap();
        }
        let note =
            "Duplicate check added in parse_options. Regression test needed; checks not run.";
        log.evict(
            Span::new(31, 36).unwrap(),
            Some(note.into()),
            EditAuthority::Model,
        )
        .unwrap();
        let rows: Vec<_> = log
            .context()
            .transcript_index()
            .into_iter()
            .filter(|row| row.span.from() == 31)
            .map(Indexed::from)
            .collect::<Vec<_>>();
        let guide = include_str!("../data/context.md");
        let doc_rows: String = guide
            .lines()
            .skip_while(|line| !line.contains("exarch-transcript `index"))
            .skip(1)
            .take_while(|line| line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(rows.len(), 2, "the fixture yields the guide's two rows");
        for row in &rows {
            let location = match &row.location {
                Location::Resident => "`resident".to_string(),
                Location::Evicted(s) => format!("`evicted [from: {}, to: {}]", s.from(), s.to()),
                Location::Withdrawn => "`withdrawn".to_string(),
            };
            let text = format!(
                "[from: {}, to: {}, role: #'{}'#, kind: #'{}'#, label: #'{}'#, bytes: {}, location: {location}]",
                row.from.0, row.to.0, row.role, row.kind, row.label, row.bytes.0
            );
            assert!(doc_rows.contains(&text), "context.md lacks `{text}`");
        }
    }

    #[test]
    fn a_payload_on_a_bare_tag_is_refused() {
        let Err(why) = Pins::decode(&tag("list", Some(FOValue::Int { value: 1 }))) else {
            panic!("`list takes nothing");
        };
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::UnexpectedPayload {
                tag: "list".into(),
                found: Found::Int(1),
            })
        );
    }

    #[test]
    fn nested_schedule_requests_preserve_domain_causes_and_payload_paths() {
        let request = |trigger| {
            tag(
                "schedules",
                Some(tag(
                    "add",
                    Some(FOValue::Map {
                        entries: vec![
                            ("trigger".into(), trigger),
                            ("label".into(), "nightly".to_string().encode()),
                            ("prompt".into(), "wake".to_string().encode()),
                        ]
                        .into(),
                    }),
                )),
            )
        };
        for (label, text, cause) in [
            (
                "cron",
                "* * * *",
                DecodeCause::host(&DecodeRefusal::Cron(
                    CronSchedule::parse("* * * *").unwrap_err(),
                )),
            ),
            (
                "after",
                "0m",
                DecodeCause::host(&DecodeRefusal::Duration(parse_duration("0m").unwrap_err())),
            ),
        ] {
            let Err(error) = Request::decode(&request(tag(label, Some(text.to_string().encode()))))
            else {
                panic!("malformed trigger")
            };
            assert_eq!(
                error,
                DecodeFailure::new(cause)
                    .payload(label)
                    .field("trigger")
                    .payload("add")
                    .payload("schedules")
            );
        }
    }

    #[test]
    fn name_note_and_regex_validation_keep_typed_causes_at_their_present_fields() {
        let mut start = launch(Memory::Amnemon, Selection::Inherit);
        start.spec.name = Name("bad name".into());
        let Err(error) = Word::decode(&tag("start", Some(start.encode()))) else {
            panic!("invalid name")
        };
        assert_eq!(
            error,
            DecodeFailure::new(DecodeCause::host(&DecodeRefusal::AgentName(
                "bad name".into()
            )))
            .field("name")
            .payload("start")
        );
        let Err(error) = Evict::decode(&FOValue::Map {
            entries: vec![
                ("from".into(), 1_i64.encode()),
                ("to".into(), 2_i64.encode()),
                ("note".into(), String::new().encode()),
            ]
            .into(),
        }) else {
            panic!("empty note")
        };
        assert_eq!(
            error,
            DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Note(NoteFailure::Empty)))
                .field("note")
        );
        let value = FOValue::Map {
            entries: vec![
                ("pattern".into(), "[".to_string().encode()),
                ("turns".into(), tag("all", None)),
            ]
            .into(),
        };
        let Err(error) = Grep::decode(&value) else {
            panic!("invalid regex")
        };
        assert_eq!(
            error.path,
            [ral_core::fact::Projection::Field("pattern".into())]
        );
        assert!(
            matches!(*error.cause, DecodeCause::Regex(RegexFailure { pattern, cause: RegexCause::Syntax(_) }) if pattern == "[")
        );
    }
}
