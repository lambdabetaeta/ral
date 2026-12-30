//! Request codecs and answer validation for the exarch harness.

use crate::card::Card;
use crate::failure::{DecodeRefusal, check_name};
use crate::mcp::{self, Address};
use crate::record::posting::Said;
use crate::record::{
    ConfigFile, Entry, GrepHits, Hit, Memory, NonEmpty, RecordedGist, Span, TranscriptTurn,
};
use crate::schedule::{CronSchedule, RequestedTrigger, ScheduleInfo, fmt_duration, parse_duration};
use ral_core::SpawnGrant;
use ral_core::data::datum::{
    self, Datum, UnsignedInt, bare, exact_keys, field, record_map, tag, tagged, unknown_tag, untag,
};
use ral_core::data::{Bytes, FOValue};
use ral_core::fact::{
    ActualValue, DecodeCause, DecodeFailure, Expected, RegexCause, RegexFailure, ValueShape,
};
use ral_core::memoized_ty;
use ral_core::protocol::{Marshalled, RecordedGrants};
use ral_core::ty::{Ty, Typed, closed_record};
use regex::Regex;

#[derive(Datum)]
pub(crate) enum Request {
    Agents(AgentsRequest),
    Schedules(SchedulesRequest),
    Pins(PinsRequest),
    Context(ContextRequest),
    Look(Look),
    Give(Give),
    McpList(Address),
    McpCall(McpCall),
    Config(ConfigRequest),
    Board(BoardRequest),
}

/// The argument codec for `exarch-<class>`.
pub(crate) trait Family: Datum {
    const CLASS: &'static str;
    fn request(self) -> Request;
}

impl Request {
    /// Answer validator for this request.
    pub(crate) fn owed(&self) -> fn(&FOValue) -> Result<(), DecodeFailure> {
        match self {
            Self::Agents(AgentsRequest::List) => is::<Vec<AgentInfo>>,
            Self::Agents(AgentsRequest::Await(_)) => is::<Deposit>,
            Self::Schedules(_) => is::<Vec<ScheduleInfo>>,
            Self::Agents(_) => is::<Summary>,
            Self::Pins(PinsRequest::Read(_)) => is::<Option<Card>>,
            Self::Pins(_) => is::<Vec<String>>,
            Self::Context(ContextRequest::List | ContextRequest::Open(_)) => is::<Vec<Entry>>,
            Self::Context(ContextRequest::Read(_)) => is::<Vec<TranscriptTurn>>,
            Self::Context(ContextRequest::Grep(_)) => is::<GrepHits>,
            Self::Context(ContextRequest::Gist(_)) | Self::Give(_) => is::<String>,
            Self::Look(_) | Self::Config(_) => is::<()>,
            Self::McpList(_) => is::<mcp::Listing>,
            Self::McpCall(_) => is::<mcp::Answer>,
            // `agent::enquiry::board` makes records of posts, which have no type here.
            Self::Board(_) => is::<FOValue>,
        }
    }
}

fn is<T: Datum>(v: &FOValue) -> Result<(), DecodeFailure> {
    T::decode(v).map(drop)
}

// ── `exarch-agents` ──────────────────────────────────────────────────────

#[derive(Datum)]
pub(crate) enum AgentsRequest {
    List,
    Start(Start),
    /// With what its grant comes to.
    Listen((Watch, RecordedGrants)),
    Stop(String),
    Dismiss(String),
    Reply(FOValue),
    Await(String),
}

const START: &str = "start";
const LISTEN: &str = "listen";

impl Family for AgentsRequest {
    const CLASS: &'static str = "agents";

    fn request(self) -> Request {
        Request::Agents(self)
    }
}

/// A model's `exarch-agents` argument. The builtin marshals the parent for `start`, and works out
/// the grant for `listen`.
pub(crate) enum Word {
    Ask(AgentsRequest),
    Spawn(Launch<Spec>),
    Listen(Launch<Watch>),
}

impl Word {
    /// # Errors
    /// The invalid field or payload, with its path.
    pub(crate) fn decode(word: &FOValue) -> Result<Self, DecodeFailure> {
        match untag(word) {
            Some((START, payload)) => datum::payload(START, payload).map(Self::Spawn),
            Some((LISTEN, payload)) => datum::payload(LISTEN, payload).map(Self::Listen),
            _ => AgentsRequest::decode(word).map(Self::Ask),
        }
    }
}

/// `` `start ``: the model's spec and its marshalled parent.
#[derive(Datum)]
pub(crate) struct Start {
    pub(crate) spec: Spec,
    pub(crate) parent: Marshalled,
}

/// What `` `listen `` asks for, beside its grant.
#[derive(Datum)]
pub(crate) struct Watch {
    pub(crate) server: Address,
    pub(crate) event: String,
    pub(crate) arguments: FOValue,
    pub(crate) name: Name,
    pub(crate) model: Selection,
    pub(crate) prompt: String,
}

/// The model's own record of a birth: a flat record read as its grant and the rest.
pub(crate) struct Launch<T> {
    pub(crate) grant: Grant,
    pub(crate) spec: T,
}

impl<T: Datum> Datum for Launch<T> {
    fn encode(self) -> FOValue {
        let FOValue::Map { entries } = self.spec.encode() else {
            unreachable!("a spec encodes to a record")
        };
        let mut entries = entries.into_inner();
        entries.push(("grant".into(), self.grant.encode()));
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        FOValue::Map {
            entries: entries.into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let FOValue::Map { entries } = v else {
            return Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::Map),
                found: ActualValue::of(v),
            }));
        };
        let rest = entries.iter().filter(|(k, _)| k != "grant").cloned();
        Ok(Self {
            grant: field(v, "grant")?,
            spec: T::decode(&FOValue::Map {
                entries: rest.collect(),
            })?,
        })
    }
}

/// A [`Launch`] as the enquiries sees it: the grant rides in the marshalled parent.
#[derive(Datum)]
pub(crate) struct Spec {
    pub(crate) prompt: String,
    pub(crate) name: Name,
    #[datum("type")]
    pub(crate) memory: Memory,
    pub(crate) model: Selection,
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

/// An `` `await `` answer carries the descendant's name and result.
#[derive(Datum)]
pub(crate) struct Deposit {
    pub(crate) name: String,
    pub(crate) reply: FOValue,
}

/// Agent counts after an enquiry other than `list` or `await`.
#[derive(Datum)]
pub struct Summary {
    /// Other live agents in the caller's tree.
    pub live: UnsignedInt<usize>,
    /// Direct children holding a reply; reading does not consume it.
    pub replied: UnsignedInt<usize>,
}

/// One live agent, for the `exarch-agents` listing.
#[derive(Datum)]
pub struct AgentInfo {
    pub name: String,
    pub spawner: Spawner,
    pub elapsed_s: UnsignedInt<u64>,
    pub state: RosterState,
    /// How long it has been parked; zero while busy.
    pub idle_s: UnsignedInt<u64>,
}

/// Who started a listed agent.
#[derive(Datum)]
pub enum Spawner {
    Human,
    Agent(String),
}

/// Roster state derived from an agent's rest, deposit and children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum)]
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

// ── `exarch-board` ───────────────────────────────────────────────────────

#[derive(Datum)]
pub(crate) enum BoardRequest {
    Post(Said),
    /// A post whose value goes with it: [`Said`] reads both.
    PostValue(Said),
    Browse(Browse),
    Read(UnsignedInt<u64>),
}

impl Family for BoardRequest {
    const CLASS: &'static str = "board";

    fn request(self) -> Request {
        Request::Board(self)
    }
}

/// `[as, text]`, and `value` when the post has one.
impl Datum for Said {
    fn encode(self) -> FOValue {
        let value = self.value.map(|value| ("value".into(), value));
        let said = [
            ("as".into(), self.audience.encode()),
            ("text".into(), self.text.encode()),
        ];
        record_map(said.into_iter().chain(value).collect())
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let value = v.field("value").cloned();
        let keys = ["as", "text", "value"];
        exact_keys(v, &keys[..2 + usize::from(value.is_some())])?;
        Ok(Self {
            audience: field(v, "as")?,
            text: field(v, "text")?,
            value,
        })
    }
}

/// Which posts, and from where on.
#[derive(Datum, Typed)]
pub(crate) struct Browse {
    pub(crate) of: Of,
    pub(crate) from: Page,
}

#[derive(Datum, Typed)]
pub(crate) enum Of {
    All,
    Mentions,
    Tag(String),
}

#[derive(Datum, Typed)]
pub(crate) enum Page {
    Newest,
    Before(i64),
}

// ── `exarch-schedules` ───────────────────────────────────────────────────

#[derive(Datum)]
pub(crate) enum SchedulesRequest {
    List,
    Add(Add),
    Remove(String),
}

impl Family for SchedulesRequest {
    const CLASS: &'static str = "schedules";

    fn request(self) -> Request {
        Request::Schedules(self)
    }
}

#[derive(Datum)]
pub(crate) struct Add {
    pub(crate) trigger: RequestedTrigger,
    pub(crate) label: String,
    pub(crate) prompt: String,
}

impl Datum for RequestedTrigger {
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

// ── `exarch-pins` ────────────────────────────────────────────────────────

#[derive(Datum)]
pub(crate) enum PinsRequest {
    Set(Pin),
    Clear(String),
    Read(String),
    List,
}

impl Family for PinsRequest {
    const CLASS: &'static str = "pins";

    fn request(self) -> Request {
        Request::Pins(self)
    }
}

#[derive(Datum)]
pub(crate) struct Pin {
    pub(crate) key: String,
    pub(crate) body: Card,
}

// ── `exarch-config` ──────────────────────────────────────────────────────

/// The whole new text of a config file.
#[derive(Datum, Typed)]
pub(crate) struct ConfigRequest {
    pub(crate) file: ConfigFile,
    pub(crate) text: String,
    pub(crate) rationale: String,
}

impl Family for ConfigRequest {
    const CLASS: &'static str = "config";

    fn request(self) -> Request {
        Request::Config(self)
    }
}

// ── `exarch-context` ─────────────────────────────────────────────────────

#[derive(Datum)]
pub(crate) enum ContextRequest {
    List,
    Open(Span),
    Read(Span),
    Grep(Grep),
    Gist(Gists),
}

impl Family for ContextRequest {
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

impl Typed for RecordedGist {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("from", Ty::int()),
            ("to", Ty::int()),
            ("text", Ty::string())
        ]))
    }
}

impl Datum for RecordedGist {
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
pub(crate) struct Gists(pub(crate) NonEmpty<RecordedGist>);

impl Datum for Gists {
    fn encode(self) -> FOValue {
        Vec::from_iter(self.0).encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let list = Vec::<RecordedGist>::decode(v)?;
        NonEmpty::collect(list)
            .map(Self)
            .ok_or_else(|| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::NoGists)))
    }
}

/// A file as `exarch-look` read it, or in a few words why it could not.
#[derive(Datum)]
pub(crate) struct Look {
    pub(crate) path: String,
    pub(crate) read: Result<Bytes, String>,
}

/// A file for the user, as `exarch-give` read it.
#[derive(Datum)]
pub(crate) struct Give {
    pub(crate) name: String,
    pub(crate) bytes: Bytes,
}

/// `mcp-call`.
#[derive(Datum)]
pub(crate) struct McpCall {
    pub(crate) address: Address,
    pub(crate) tool: String,
    pub(crate) arguments: FOValue,
}

/// Which nodes a `` `grep `` covers.
#[derive(Datum, Typed)]
pub(crate) enum GrepScope {
    All,
    Only(Span),
}

/// A Rust regex over what the turns and gists say.
pub(crate) struct Grep {
    pub(crate) pattern: Regex,
    pub(crate) scope: GrepScope,
}

impl Datum for Grep {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("pattern".into(), self.pattern.as_str().to_string().encode()),
            ("over".into(), self.scope.encode()),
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
            scope: field(v, "over")?,
        })
    }
}

impl Datum for Entry {
    fn encode(self) -> FOValue {
        spanned(
            self.span,
            [
                ("kind", self.kind.encode()),
                ("when", self.when.encode()),
                ("tokens", self.tokens.encode()),
                ("text", self.text.encode()),
            ],
        )
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["from", "to", "kind", "when", "tokens", "text"])?;
        Ok(Self {
            span: ends(v)?,
            kind: field(v, "kind")?,
            when: field(v, "when")?,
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

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::data::datum::record_map;
    use ral_core::environ::EnvVars;

    fn launch(memory: Memory, model: Selection) -> Launch<Spec> {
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
        let net = vec![tag("any", None)].encode();
        record_map(vec![("deny".into(), record_map(vec![("net".into(), net)]))])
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
        let parent = ral_core::Builtins::default()
            .shell(
                ral_core::io::terminal::TerminalState::default(),
                ral_core::test_helper::process_cwd(),
            )
            .expect("a test host resolves its baseline")
            .marshal(&SpawnGrant::Inherit);
        let start = |memory, model| {
            let (spec, parent) = (launch(memory, model).spec, parent.clone());
            Request::Agents(AgentsRequest::Start(Start { spec, parent }))
        };
        let add = |trigger| {
            Request::Schedules(SchedulesRequest::Add(Add {
                trigger,
                label: "nightly".into(),
                prompt: "wake".into(),
            }))
        };
        let expr = "0 9 * * 1-5";
        let cron = RequestedTrigger::Cron {
            schedule: CronSchedule::parse(expr).unwrap(),
            expr: expr.into(),
        };
        let body = Card(vec![crate::card::Mark::Text {
            spans: vec![crate::card::Span::plain("hi")],
        }]);
        let key = || "tasks".to_string();
        let span = Span::new(1, 3).unwrap();
        let grep = |scope| {
            let pattern = Regex::new("first (prompt|answer)").unwrap();
            Request::Context(ContextRequest::Grep(Grep { pattern, scope }))
        };
        let gist = Gists(NonEmpty::one(RecordedGist {
            span,
            text: "done".into(),
            by: crate::record::Author::Agent,
        }));
        let said = |value| Said {
            audience: crate::record::Audience::Private,
            text: "@scout hi".into(),
            value,
        };
        for request in [
            Request::Context(ContextRequest::List),
            Request::Context(ContextRequest::Open(span)),
            Request::Context(ContextRequest::Read(span)),
            grep(GrepScope::All),
            grep(GrepScope::Only(span)),
            Request::Context(ContextRequest::Gist(gist)),
            Request::Agents(AgentsRequest::List),
            start(Memory::Amnemon, Selection::Inherit),
            start(Memory::Mnemon, Selection::Role("other-model".into())),
            Request::Board(BoardRequest::Post(said(None))),
            Request::Board(BoardRequest::PostValue(said(Some(restriction())))),
            Request::Board(BoardRequest::Browse(Browse {
                of: Of::Tag("parser".into()),
                from: Page::Before(3),
            })),
            Request::Board(BoardRequest::Read(UnsignedInt(3))),
            Request::Agents(AgentsRequest::Stop("scout".into())),
            Request::Agents(AgentsRequest::Dismiss("scout".into())),
            Request::Agents(AgentsRequest::Reply(FOValue::Unit)),
            Request::Agents(AgentsRequest::Reply(restriction())),
            Request::Agents(AgentsRequest::Await("scout".into())),
            Request::Schedules(SchedulesRequest::List),
            add(RequestedTrigger::After(parse_duration("2h").unwrap())),
            add(cron),
            Request::Schedules(SchedulesRequest::Remove("nightly".into())),
            Request::Pins(PinsRequest::Set(Pin { key: key(), body })),
            Request::Pins(PinsRequest::Clear(key())),
            Request::Pins(PinsRequest::Read(key())),
            Request::Pins(PinsRequest::List),
            Request::Give(Give {
                name: "poster.pdf".into(),
                bytes: vec![0, 159, 255].into(),
            }),
            Request::McpCall(McpCall {
                address: "https://mcp.example.com/mcp".parse().unwrap(),
                tool: "search".into(),
                arguments: restriction(),
            }),
        ] {
            let encoded = request.encode();
            let back = Request::decode(&encoded).unwrap_or_else(|why| panic!("{why}: {encoded:?}"));
            assert_eq!(back.encode(), encoded);
        }
        // Only the harness arms toward an instant.
        let at = tag("at", Some(text(&jiff::Timestamp::now().to_string())));
        assert!(RequestedTrigger::decode(&at).is_err());
    }

    /// A reply may be the unit value, so its payload alone may be left out; a
    /// bare tag takes none.
    #[test]
    fn a_tag_takes_its_payload_or_none() {
        for payload in [None, Some(FOValue::Unit)] {
            assert!(matches!(
                Word::decode(&tag("reply", payload.clone())),
                Ok(Word::Ask(AgentsRequest::Reply(FOValue::Unit)))
            ));
            for label in ["start", "stop", "dismiss", "await"] {
                assert_eq!(
                    cause(AgentsRequest::decode(&tag(label, payload.clone()))),
                    DecodeFailure::new(DecodeCause::MissingPayload(label.into()))
                );
            }
        }
        let unexpected = DecodeCause::UnexpectedPayload {
            tag: "list".into(),
            found: ActualValue::Int(1),
        };
        assert_eq!(
            cause(PinsRequest::decode(&tag("list", Some(1_i64.encode())))),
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
            (Request::Agents(AgentsRequest::List), vec![agent].encode()),
            (
                Request::Agents(AgentsRequest::Await(text("scout"))),
                Deposit {
                    name: text("scout"),
                    reply: FOValue::Unit,
                }
                .encode(),
            ),
            (
                Request::Agents(AgentsRequest::Stop(text("scout"))),
                summary.encode(),
            ),
            (
                Request::Schedules(SchedulesRequest::List),
                vec![schedule].encode(),
            ),
            (
                Request::Pins(PinsRequest::Clear(text("k"))),
                vec![text("k")].encode(),
            ),
            (
                Request::Pins(PinsRequest::Read(text("k"))),
                tag("none", None),
            ),
            (
                Request::Pins(PinsRequest::Read(text("k"))),
                tag("some", Some(card.encode())),
            ),
            (Request::Pins(PinsRequest::List), vec![text("k")].encode()),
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
        let keys = ["allow", "deny"];
        let shape = DecodeCause::Shape {
            expected: Expected::Record(keys.map(Into::into).into()),
            found: ActualValue::of(&text("everything")),
        };
        let unexpected = DecodeCause::UnexpectedPayload {
            tag: "confined".into(),
            found: ActualValue::Int(1),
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
            SpawnGrant::Profile(label.to_owned())
                .resolve(crate::policy::named_profile, &resolver)
                .unwrap_or_else(|e| panic!("grant `{label}: {e}"));
        }
        let error = crate::policy::named_profile("bogus").unwrap_err();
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
            cause(SchedulesRequest::decode(&tag("add", Some(add))))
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
