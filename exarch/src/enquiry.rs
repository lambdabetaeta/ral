//! Request codecs and answer validation for the exarch harness.

use crate::card::{Card, encode_card, value_to_card};
use crate::failure::{CardFailure, DecodeRefusal, check_name};
use crate::record::{
    Entry, Found as Hits, Hit, Memory, NodeKind, NonEmpty, Span, Speaker, Stretch,
    TranscriptMessage, TranscriptPart, TranscriptTurn,
};
use crate::schedule::{Asked, CronSchedule, ScheduleInfo, fmt_duration, parse_duration};
use ral_core::SpawnGrant;
use ral_core::data::FOValue;
use ral_core::data::datum::{
    self, Datum, UnsignedInt, bare, exact_keys, field, record_map, tag, tagged, unknown_tag, untag,
};
use ral_core::fact::{
    DecodeCause, DecodeFailure, Expected, Found, RegexCause, RegexFailure, ValueShape,
};
use ral_core::protocol::Marshalled;
use ral_core::ty::{Ty, Typed, closed_record};
use ral_core::{label, memoized_ty, record, variant};
use regex::Regex;
use strum::{IntoStaticStr, VariantArray};

pub(crate) enum Request {
    Agents(Agents),
    Schedules(Schedules),
    Pins(Pins),
    Context(Context),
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
});

impl Request {
    /// Answer validator for this request.
    pub(crate) fn owed(&self) -> fn(&FOValue) -> Result<(), DecodeFailure> {
        match self {
            Self::Agents(Agents::List) => is::<Vec<AgentInfo>>,
            Self::Agents(Agents::Read(_)) => is::<Deposit>,
            Self::Agents(_) => is::<Summary>,
            Self::Schedules(_) => is::<Vec<ScheduleInfo>>,
            Self::Pins(Pins::Read(_)) => is::<Option<Card>>,
            Self::Pins(_) => is::<Vec<String>>,
            Self::Context(Context::List | Context::Open(_)) => is::<Vec<Entry>>,
            Self::Context(Context::Read(_)) => is::<Vec<TranscriptTurn>>,
            Self::Context(Context::Grep(_)) => is::<Hits>,
            Self::Context(Context::Gist(_)) => is::<String>,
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
    pub live: UnsignedInt<usize>,
    /// Direct children holding a reply; reading does not consume it.
    pub replied: UnsignedInt<usize>,
}

record!(Summary {
    live: "live",
    replied: "replied",
});

/// One live agent, for the `exarch-agents` listing.
pub struct AgentInfo {
    pub name: String,
    pub spawner: Spawner,
    pub elapsed_s: UnsignedInt<u64>,
    pub state: RosterState,
    /// How long it has been parked; zero while busy.
    pub idle_s: UnsignedInt<u64>,
}

record!(AgentInfo {
    name: "name",
    spawner: "spawner",
    elapsed_s: "elapsed-s",
    state: "state",
    idle_s: "idle-s",
});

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

record!(typed ScheduleInfo {
    label: "label",
    trigger: "trigger",
    next_s: "next-s",
    fires: "fires",
});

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
    List,
    Open(Span),
    Read(Span),
    Grep(Grep),
    Gist(Gists),
}

variant!(Context {
    List: "list",
    Open(Span): "open",
    Read(Span): "read",
    Grep(Grep): "grep",
    Gist(Gists): "gist",
});

impl Family for Context {
    const CLASS: &'static str = "context";

    fn request(self) -> Request {
        Request::Context(self)
    }
}

/// A record that says its stretch among its own fields.
fn spanned(span: Span, rest: impl IntoIterator<Item = (&'static str, FOValue)>) -> FOValue {
    let ends = [("from", span.from()), ("to", span.to())];
    let ends = ends.map(|(key, id)| (key, UnsignedInt(id).encode()));
    let fields = ends.into_iter().chain(rest);
    record_map(fields.map(|(key, value)| (key.into(), value)).collect())
}

fn ends(v: &FOValue) -> Result<Span, DecodeFailure> {
    Span::new(
        field::<UnsignedInt<_>>(v, "from")?.0,
        field::<UnsignedInt<_>>(v, "to")?.0,
    )
    .map_err(|e| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::TurnSpan(e))))
}

impl Typed for Span {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[("from", Ty::int()), ("to", Ty::int())]))
    }
}

/// `[from: Int, to: Int]`, as every stretch reads at the surface.
impl Datum for Span {
    fn encode(self) -> FOValue {
        spanned(self, [])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to"])?;
        ends(v)
    }
}

/// The most bytes a gist's text has.
const GIST_BYTES: usize = 2000;

impl Typed for Stretch {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("from", Ty::int()),
            ("to", Ty::int()),
            ("text", Ty::string())
        ]))
    }
}

impl Datum for Stretch {
    fn encode(self) -> FOValue {
        spanned(self.span, [("text", self.text.encode())])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to", "text"])?;
        let span = ends(v)?;
        let text: String = field(v, "text")?;
        if text.len() > GIST_BYTES {
            let refusal = DecodeRefusal::LongGist {
                bytes: text.len().into(),
                limit: GIST_BYTES.into(),
            };
            return Err(DecodeFailure::new(DecodeCause::host(&refusal)).field("text"));
        }
        let by = crate::record::Author::Agent;
        Ok(Self { span, text, by })
    }
}

/// One list of gists.
pub(crate) struct Gists(pub(crate) NonEmpty<Stretch>);

impl Datum for Gists {
    fn encode(self) -> FOValue {
        Vec::from_iter(self.0).encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let list = Vec::<Stretch>::decode(v)?;
        NonEmpty::collect(list)
            .map(Self)
            .ok_or_else(|| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::NoGists)))
    }
}

/// Which nodes a `` `grep `` covers.
pub(crate) enum Over {
    All,
    Only(Span),
}

variant!(typed Over {
    All: "all",
    Only(Span): "only",
});

/// A Rust regex over what the turns and gists say.
pub(crate) struct Grep {
    pub(crate) pattern: Regex,
    pub(crate) over: Over,
}

impl Datum for Grep {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("pattern".into(), self.pattern.as_str().to_string().encode()),
            ("over".into(), self.over.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["pattern", "over"])?;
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
            over: field(v, "over")?,
        })
    }
}

impl Datum for Entry {
    fn encode(self) -> FOValue {
        spanned(
            self.span,
            [
                ("kind", self.kind.encode()),
                ("tokens", self.tokens.encode()),
                ("text", self.text.encode()),
            ],
        )
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to", "kind", "tokens", "text"])?;
        Ok(Self {
            span: ends(v)?,
            kind: field(v, "kind")?,
            tokens: field(v, "tokens")?,
            text: field(v, "text")?,
        })
    }
}

impl Datum for Hit {
    fn encode(self) -> FOValue {
        spanned(
            self.span,
            [
                ("kind", self.kind.encode()),
                ("under", self.under.encode()),
                ("line", self.line.encode()),
                ("text", self.text.encode()),
            ],
        )
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to", "kind", "under", "line", "text"])?;
        Ok(Self {
            span: ends(v)?,
            kind: field(v, "kind")?,
            under: field(v, "under")?,
            line: field(v, "line")?,
            text: field(v, "text")?,
        })
    }
}

label!(NodeKind);
label!(Speaker);

record!(Hits {
    hits: "hits",
    total: "total",
});

record!(TranscriptTurn {
    turn: "turn",
    kind: "kind",
    messages: "messages",
});

record!(TranscriptMessage {
    role: "role",
    parts: "parts",
});

variant!(TranscriptPart {
    Text { content: "content" }: "text",
    Program { tool: "tool", source: "source", keys: "keys" }: "program",
    Result { content: "content" }: "result",
    Reasoning { content: "content" }: "reasoning",
    Binary { content_type: "content-type", name: "name", bytes: "bytes" }: "binary",
    Custom { provider: "provider", model: "model" }: "custom",
});

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::data::datum::record_map;
    use ral_core::environ::EnvVars;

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

    fn restriction() -> FOValue {
        record_map(vec![("net".into(), tag("offline", None))])
    }

    fn text(text: &str) -> FOValue {
        text.to_string().encode()
    }

    fn cause<T>(decoded: Result<T, DecodeFailure>) -> DecodeFailure {
        match decoded {
            Err(why) => why,
            Ok(_) => panic!("a malformed value must be refused"),
        }
    }

    #[test]
    fn every_request_round_trips() {
        let parent = ral_core::HostSurface::default()
            .shell(
                ral_core::io::terminal::TerminalState::default(),
                ral_core::test_helper::process_cwd(),
            )
            .expect("a test host resolves its baseline")
            .marshal(&SpawnGrant::Inherit);
        let start = |memory, model| {
            let (spec, parent) = (launch(memory, model).spec, parent.clone());
            Request::Agents(Agents::Start(Start { spec, parent }))
        };
        let add = |trigger| {
            Request::Schedules(Schedules::Add(Add {
                trigger,
                label: "nightly".into(),
                prompt: "wake".into(),
            }))
        };
        let expr = "0 9 * * 1-5";
        let cron = Asked::Cron {
            schedule: CronSchedule::parse(expr).unwrap(),
            expr: expr.into(),
        };
        let body = Card(vec![crate::card::Mark::Text {
            spans: vec![crate::card::Span::plain("hi")],
        }]);
        let key = || "tasks".to_string();
        let span = Span::new(1, 3).unwrap();
        let grep = |over| {
            let pattern = Regex::new("first (prompt|answer)").unwrap();
            Request::Context(Context::Grep(Grep { pattern, over }))
        };
        let gist = Gists(NonEmpty::one(Stretch {
            span,
            text: "done".into(),
            by: crate::record::Author::Agent,
        }));
        for request in [
            Request::Context(Context::List),
            Request::Context(Context::Open(span)),
            Request::Context(Context::Read(span)),
            grep(Over::All),
            grep(Over::Only(span)),
            Request::Context(Context::Gist(gist)),
            Request::Agents(Agents::List),
            start(Memory::Amnemon, Selection::Inherit),
            start(Memory::Mnemon, Selection::Role("other-model".into())),
            Request::Agents(Agents::Message(Message {
                to: "parent".into(),
                text: "hi".into(),
            })),
            Request::Agents(Agents::Stop("scout".into())),
            Request::Agents(Agents::Dismiss("scout".into())),
            Request::Agents(Agents::Reply(FOValue::Unit)),
            Request::Agents(Agents::Reply(restriction())),
            Request::Agents(Agents::Read("scout".into())),
            Request::Schedules(Schedules::List),
            add(Asked::After(parse_duration("2h").unwrap())),
            add(cron),
            Request::Schedules(Schedules::Remove("nightly".into())),
            Request::Pins(Pins::Set(Pin { key: key(), body })),
            Request::Pins(Pins::Clear(key())),
            Request::Pins(Pins::Read(key())),
            Request::Pins(Pins::List),
        ] {
            let wire = request.encode();
            let back = Request::decode(&wire).unwrap_or_else(|why| panic!("{why}: {wire:?}"));
            assert_eq!(back.encode(), wire);
        }
        // Only the harness arms toward an instant.
        let at = tag("at", Some(text(&jiff::Timestamp::now().to_string())));
        assert!(Asked::decode(&at).is_err());
    }

    /// A reply may be the unit value, so its payload alone may be left out; a
    /// bare tag takes none.
    #[test]
    fn a_tag_takes_its_payload_or_none() {
        for payload in [None, Some(FOValue::Unit)] {
            assert!(matches!(
                Word::decode(&tag("reply", payload.clone())),
                Ok(Word::Ask(Agents::Reply(FOValue::Unit)))
            ));
            for label in ["start", "message", "stop", "dismiss", "read"] {
                assert_eq!(
                    cause(Agents::decode(&tag(label, payload.clone()))),
                    DecodeFailure::new(DecodeCause::MissingPayload(label.into()))
                );
            }
        }
        let unexpected = DecodeCause::UnexpectedPayload {
            tag: "list".into(),
            found: Found::Int(1),
        };
        assert_eq!(
            cause(Pins::decode(&tag("list", Some(1_i64.encode())))),
            DecodeFailure::new(unexpected)
        );
    }

    #[test]
    fn every_request_owes_the_answer_of_its_own_shape() {
        let text = str::to_string;
        let agent = AgentInfo {
            name: text("scout"),
            spawner: Spawner::Human,
            elapsed_s: UnsignedInt(3),
            state: RosterState::Busy,
            idle_s: UnsignedInt(0),
        };
        let summary = Summary {
            live: UnsignedInt(1),
            replied: UnsignedInt(0),
        };
        let schedule = ScheduleInfo {
            label: text("nightly"),
            trigger: text("after 2h"),
            next_s: UnsignedInt(7),
            fires: UnsignedInt(0),
        };
        let card = Card(vec![crate::card::Mark::Text {
            spans: vec![crate::card::Span::plain("hi")],
        }]);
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
            (
                Request::Pins(Pins::Clear(text("k"))),
                vec![text("k")].encode(),
            ),
            (Request::Pins(Pins::Read(text("k"))), tag("none", None)),
            (
                Request::Pins(Pins::Read(text("k"))),
                tag("some", Some(card.encode())),
            ),
            (Request::Pins(Pins::List), vec![text("k")].encode()),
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

    fn bare_grant_tags() -> impl Iterator<Item = &'static str> {
        std::iter::once("inherit").chain(crate::policy::spawn_profiles())
    }

    #[test]
    fn a_grant_admits_each_spawn_profile_bare_and_a_restriction_as_written() {
        for label in bare_grant_tags() {
            let grant = Grant::decode(&tag(label, None)).unwrap().0;
            assert!(
                match &grant {
                    SpawnGrant::Inherit => label == "inherit",
                    SpawnGrant::Profile(profile) => profile == label,
                    SpawnGrant::Restrict(_) => false,
                },
                "`{label}"
            );
        }
        let restrict = tag("restrict", Some(restriction()));
        let SpawnGrant::Restrict(record) = Grant::decode(&restrict).unwrap().0 else {
            panic!("`restrict must read as a restriction");
        };
        assert_eq!(record.encode(), restriction());
    }

    /// A profile a human alone may choose is no tag here, whatever it carries.
    #[test]
    fn a_grant_refuses_other_profiles_and_malformed_payloads() {
        let offered: Vec<_> = bare_grant_tags().chain(["restrict"]).collect();
        for label in ["profile", "dangerous", "minimal"] {
            assert_eq!(
                cause(Grant::decode(&tag(label, Some(text("confined"))))),
                unknown_tag(label, &offered)
            );
        }
        let keys = ["exec", "fs", "net", "gpu", "editor", "shell"];
        let shape = DecodeCause::Shape {
            expected: Expected::Record(keys.map(Into::into).into()),
            found: Found::of(&text("everything")),
        };
        let unexpected = DecodeCause::UnexpectedPayload {
            tag: "confined".into(),
            found: Found::Int(1),
        };
        for (grant, why) in [
            (
                tag("confined", Some(1_i64.encode())),
                DecodeFailure::new(unexpected),
            ),
            (
                tag("restrict", None),
                DecodeFailure::new(DecodeCause::MissingPayload("restrict".into())),
            ),
            (
                tag("restrict", Some(text("everything"))),
                DecodeFailure::new(shape).payload("restrict"),
            ),
        ] {
            assert_eq!(cause(Grant::decode(&grant)), why);
        }
    }

    #[test]
    fn every_grant_profile_resolves_to_a_bake_in_profile() {
        use strum::VariantArray as _;

        let cwd = ral_core::test_helper::process_cwd();
        let resolver = ral_core::authority::grant::freeze::GrantResolver::at(EnvVars::new(), cwd)
            .with_scratch(Some(std::env::temp_dir().to_string_lossy()));
        for label in crate::policy::spawn_profiles() {
            crate::policy::resolve_profile(label, &resolver)
                .unwrap_or_else(|e| panic!("grant `{label}: {e}"));
        }
        let error = crate::policy::resolve_profile("bogus", &resolver).unwrap_err();
        let offered = crate::policy::Profile::VARIANTS.iter();
        let unknown = crate::failure::PolicyFailure::UnknownProfile {
            name: "bogus".into(),
            offered: offered.map(ToString::to_string).collect(),
        };
        assert_eq!(
            error.reason,
            ral_core::fact::Reason::host(&crate::failure::ExarchFailure::Policy(unknown))
        );
    }

    /// A refusal keeps its domain's own cause, at the path to what it refuses.
    #[test]
    fn a_domain_refusal_is_told_at_its_place() {
        let trigger = |label: &str, given: &str| {
            let add = record_map(vec![
                ("trigger".into(), tag(label, Some(text(given)))),
                ("label".into(), text("nightly")),
                ("prompt".into(), text("wake")),
            ]);
            cause(Schedules::decode(&tag("add", Some(add))))
        };
        let cron = CronSchedule::parse("* * * *").unwrap_err();
        let duration = parse_duration("0m").unwrap_err();
        for (label, given, refusal) in [
            ("cron", "* * * *", DecodeRefusal::Cron(cron)),
            ("after", "0m", DecodeRefusal::Duration(duration)),
        ] {
            assert_eq!(
                trigger(label, given),
                DecodeFailure::new(DecodeCause::host(&refusal))
                    .payload(label)
                    .field("trigger")
                    .payload("add")
            );
        }

        let mut start = launch(Memory::Amnemon, Selection::Inherit);
        assert!(matches!(
            Word::decode(&tag("start", Some(start.encode()))),
            Ok(Word::Spawn(_))
        ));
        start = launch(Memory::Amnemon, Selection::Inherit);
        start.spec.name = Name("bad name".into());
        let refusal = DecodeRefusal::AgentName("bad name".into());
        assert_eq!(
            cause(Word::decode(&tag("start", Some(start.encode())))),
            DecodeFailure::new(DecodeCause::host(&refusal))
                .field("name")
                .payload("start")
        );
    }
}
