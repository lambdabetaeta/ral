//! One log. Each line decides an entire action; a [`Commit`] is its
//! projection onto one agent.
//!
//! A `Record` is one of four classes: [`Transcript`] (verbatim payloads the
//! context folds), [`Control`] (mail, schedules, model, pins and what else a resume needs), [`ViewEvent`]
//! (presentation), and [`Forensic`] (evidence and diagnostics; it folds nothing). Nothing
//! outside this module tree reads physical lines.
//!
//! [`Transient`] is what no line says: it goes into [`crate::exarchate::Live`], and dies
//! with the process.
#![deny(unused_results)]
#![deny(clippy::let_underscore_must_use)]
#![deny(clippy::wildcard_enum_match_arm)]

pub(crate) mod context;
mod control;
mod decision;
mod event;
pub mod fault;
mod forest;
pub(crate) mod inflight;
mod log;
mod mail;
mod message;
mod model;
mod non_empty;
pub(crate) mod posting;
pub(crate) mod recover;
mod remote;
mod schedules;
mod view;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod tests;

pub use crate::failure::{Cause, Status};
pub use crate::picture::Picture;
pub use crate::policy::Sandbox;
pub use crate::provider::ModelSelection;
use crate::provider::PickByName;
use crate::schedule::Cron;
pub use context::{
    Author, Entry, GrepHits, Hit, NodeKind, RecordedGist, Span, Speaker, TranscriptMessage,
    TranscriptPart, TranscriptTurn,
};
pub(crate) use context::{Outline, OutlineRow, Summaries};
pub(crate) use context::{completion, fold_transcripts, quiesce_rows, transcript_witness};
pub(crate) use control::{ControlState, Pins};
pub use decision::Refusal;
pub(crate) use decision::{Birth, BirthKind, Decision, Dismisser, Line, PreState, ShellLocation};
#[cfg(test)]
pub(crate) use event::tests::table as event_table;
pub use event::{Event, Sign};
pub(crate) use forest::{End, Forest, Node};
pub(crate) use inflight::{act_line, escape_line_breaks, evidence};
pub(crate) use log::{AgentActivity, AppendError, Appended, Draft, Ledger, Log, Replay, commits};
pub use log::{Failure, Unavailable};
#[cfg(test)]
pub(crate) use log::{commit_line, parse_line, sample_lines};
pub use mail::{Mail, UserMessage};
pub(crate) use mail::{grouped, joined, listed, or_a_picture, said, wakeup_text};
pub use message::prose;
pub use model::Model;
pub use non_empty::NonEmpty;
#[cfg(unix)]
pub(crate) use remote::MachineBoot;
pub use remote::RemoteEngine;
pub use remote::Token;
pub use schedules::Schedules;
pub use view::{Block, BlockKind, Blocks, Burst, Call, Delta, Member, Verdict};

// Defined in `app`, the layer below, whose `resume_candidates` tells a recorded
// run by it.
pub use crate::app::RECORD;

use crate::card::{Card, Change};
use crate::policy::Profile;
use crate::provider::{ProviderError, ReplyAuthor, Tuning, UpstreamList, Usage};
use genai::chat::ChatMessage;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::ty::Typed;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::Range;
use strum::Display;

/// The `cmd` recorded for an unparseable tool call.
pub(crate) const INVALID_INPUT: &str = "<invalid input>";

/// The identity of an agent node — the trunk and every forked child alike.
///
/// Opaque, and what the protocol carries: every `exarch-agents` tag and every line
/// of the log names a node by this.  It is a routing key, not an authority — an `exarch-agents` tag
/// resolves by name through the fleet, and the frontend matches an arriving
/// id against the tab it was handed at that agent's birth.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentId(u64);

impl AgentId {
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The number of a post on the board; 0 names none.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct PostingId(pub u64);

impl fmt::Display for PostingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Who may read a post on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Datum, Typed, Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Audience {
    Public,
    Private,
}

/// The commit number of the record that opened a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(u64);

impl JobId {
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl From<u64> for JobId {
    fn from(commit: u64) -> Self {
        Self(commit)
    }
}

/// Whether a child starts blank or inherits its parent's conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
#[serde(rename_all = "snake_case")]
pub enum Memory {
    Amnemon,
    Mnemon,
}

/// The agent's current activity, including idle time.
///
/// Every moment of a session's life is one of these, so a frontend can
/// always name the one it is in, including the idle one no label ever announced.
/// The transition is the delta ([`Transient::State`]); the states themselves
/// carry no clock and no counter.  A frontend times its own residence in one, which is
/// what makes a silent provider stream legible: [`Self::AwaitingModel`] standing
/// for minutes with no token arriving is a stall, where a label reset by each
/// arriving chunk could not tell the two apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// Parked at a human-input boundary, or between one and the next: nothing
    /// is in flight and the prompt is the agent's own next move.
    Ready,
    /// A step is open — the request in flight, or its response streaming.  The
    /// two are one state because the boundary between them is not the worker's
    /// to know; a frontend tells them apart by whether anything has arrived.
    AwaitingModel,
    /// The request failed, and is made again after a wait.
    WaitingToRetry,
    /// A `ral` call is evaluating.
    Evaluating,
    /// Parked on a live child's result: a wait on the fleet, not on the human.
    WaitingOnAgents,
}

impl AgentState {
    /// The status-line label — lower case, unpunctuated; a frontend adds its
    /// own continuation mark to the [`Self::pending`] ones.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::AwaitingModel => "awaiting model",
            Self::WaitingToRetry => "waiting to retry",
            Self::Evaluating => "evaluating",
            Self::WaitingOnAgents => "waiting on agents",
        }
    }

    /// Whether work is outstanding.  [`Self::Ready`] is the one settled state,
    /// so this is what a frontend keys a spinner, a repaint tick, or an elapsed
    /// clock on.
    #[must_use]
    pub fn pending(self) -> bool {
        self != Self::Ready
    }
}

/// One fact a session recorded, in one of four classes.
#[derive(Debug, Clone)]
pub enum Record {
    Transcript(Transcript),
    Control(Control),
    Display(ViewEvent),
    Forensic(Forensic),
}

impl From<Transcript> for Record {
    fn from(p: Transcript) -> Self {
        Self::Transcript(p)
    }
}
impl From<Control> for Record {
    fn from(c: Control) -> Self {
        Self::Control(c)
    }
}
impl From<ViewEvent> for Record {
    fn from(d: ViewEvent) -> Self {
        Self::Display(d)
    }
}
impl From<Forensic> for Record {
    fn from(f: Forensic) -> Self {
        Self::Forensic(f)
    }
}

/// Recorded changes to an agent's mail, schedules, pins, model and life.
#[derive(Debug, Clone)]
pub enum Control {
    /// The head of every log and nowhere else.
    SessionStarted {
        lineage: Lineage,
        started: Started,
    },
    SessionResumed {
        interrupted: bool,
        imported: Vec<PostId>,
    },
    SessionClosed,
    /// The agent does nothing until a post wakes it: see [`Life::Dismissed`].
    Dismissed,
    Cleared,
    Rebound,
    /// Its commit names the job.
    JobOpened,
    JobSettled {
        job: JobId,
        stopped: bool,
    },
    /// What the agent has in hand is stopped.
    Stopped,
    Status {
        status: Status<FOValue>,
    },
    /// Its commit names the post.
    Posted(Post),
    /// Each became a prompt or a command, and keeps its debt until a `Status`.
    Taken {
        posts: NonEmpty<PostId>,
    },
    /// Left unread, and takes its debt with it.
    Withdrawn {
        posts: NonEmpty<PostId>,
    },
    Scheduled {
        label: String,
        schedule: Schedule,
    },
    Unscheduled {
        label: String,
    },
    ModelChanged {
        selected: ModelSelection,
    },
    /// The slot `key` now holds `card`, or nothing.
    Pinned {
        key: String,
        card: Option<Card>,
    },
    /// The change of a config file that the agent asks for now, or none any more.
    Proposed(Option<Box<Proposal>>),
    /// A replacement folder brief for the agent.
    Briefed(Brief),
    /// `model` is the model in force.
    WindowNarrowed {
        model: String,
        context_window: u64,
    },
    /// The agent's shell is now this engine at a place. Nothing is sent to it before the line is
    /// certified.
    EngineMade(RemoteEngine),
    /// The new sandbox for the exarchate.
    Sandboxed(Sandbox),
    /// This line records a numbered action from `window`.
    Asked {
        window: Token,
        action: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Started {
    pub name: String,
    pub selected: ModelSelection,
    #[serde(with = "ral_core::data::datum::as_datum")]
    pub grants: ral_core::protocol::RecordedGrants,
    /// The local time at birth; `None` for an agent without tools.
    pub began: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lineage {
    Start,
    Helper { parent: AgentId },
    Listener { parent: AgentId },
    New { actor: AgentId },
    Branch { actor: AgentId },
}

impl Lineage {
    pub fn parent(self) -> Option<AgentId> {
        match self {
            Self::Helper { parent } | Self::Listener { parent } => Some(parent),
            Self::Start { .. } | Self::New { .. } | Self::Branch { .. } => None,
        }
    }

    pub(crate) fn listens(self) -> bool {
        matches!(self, Self::Listener { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Idle,
    Working(JobId),
    /// The job is open until it is settled as stopped.
    Stopping(JobId),
    Interrupted,
    /// It starts nothing until a post that may wake it: the person's, or, where the person's word
    /// does not stand on it, its parent's.
    Dismissed {
        by_person: bool,
    },
}

/// The commit that posted an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PostId(u64);

impl PostId {
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The post `commit` names: its commit number.
    pub(crate) fn of(commit: &Commit) -> Self {
        Self(commit.number())
    }

    pub(crate) fn at(line: u64) -> Self {
        Self(line)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub sender: Sender,
    pub text: String,
    pub pictures: Vec<Picture>,
}

impl Post {
    /// Whether they are a human's words.
    pub(crate) fn is_spoken(&self) -> bool {
        matches!(self.sender, Sender::Human | Sender::Seed(SeedKind::Prompt))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Sender {
    Human,
    Agent {
        from: AgentId,
        audience: Audience,
    },
    Report {
        child: AgentId,
    },
    Surface,
    Wakeup {
        booking: u64,
        origin: ScheduleOrigin,
    },
    /// A server that the agent listens to.
    Server,
    Command(AgentCommand),
    /// What came of a question that this agent asked the person. Not `done` while a yes is being
    /// carried out: until then nobody takes it up.
    Answer {
        done: bool,
    },
    Seed(SeedKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeedKind {
    Continue,
    Prompt,
}

/// What a window has an agent do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentCommand {
    New {
        name: Option<String>,
    },
    Branch {
        name: Option<String>,
    },
    Context,
    /// With the asking window's own memory, which only it can measure.
    Status {
        window: Option<u64>,
    },
    Clear,
    Rewind(u64),
    Folder(FolderChange),
    Model(PickByName),
}

impl fmt::Display for AgentCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let open = |f: &mut fmt::Formatter<'_>, slash, name: &Option<String>| {
            f.write_str(slash)?;
            name.iter().try_for_each(|name| write!(f, " {name}"))
        };
        match self {
            Self::New { name } => open(f, "/new", name),
            Self::Branch { name } => open(f, "/branch", name),
            Self::Context => f.write_str("/context"),
            Self::Status { .. } => f.write_str("/status"),
            Self::Clear => f.write_str("/clear"),
            Self::Rewind(turn) => write!(f, "/rewind {turn}"),
            Self::Folder(change) => change.fmt(f),
            Self::Model(named) => write!(f, "/model {}", named.model),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FolderChange {
    Share {
        folder: String,
        read_only: bool,
    },
    /// Take back the folder at this place of [`Brief::folders`].
    Withdraw {
        folder: usize,
        survivors: Survivors,
    },
}

impl fmt::Display for FolderChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Share { folder, .. } => write!(f, "sharing {folder}"),
            Self::Withdraw { .. } => f.write_str("taking a folder back"),
        }
    }
}

/// How a folder change handles commands left running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Survivors {
    /// Leave them; where any may hold the folder, nothing changes.
    Spare,
    /// Stop every one of them, whether it holds the folder or not.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub prompt: String,
    pub trigger: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cron: Option<Cron>,
    pub next_unix_ms: u64,
    pub fires: u64,
    pub origin: ScheduleOrigin,
}

/// What an agent was born to hear at an MCP server, all before `cursor` being in its mail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listening {
    #[serde(with = "ral_core::data::datum::as_datum")]
    pub(crate) server: crate::mcp::Address,
    pub event: String,
    #[serde(with = "ral_core::data::datum::as_datum")]
    pub arguments: ral_core::data::FOValue,
    pub cursor: String,
    pub prompt: String,
}

impl Listening {
    /// What is heard, and where.
    pub(crate) fn source(&self) -> String {
        format!(
            "hears '{}' at {}",
            escape_line_breaks(&self.event),
            self.server
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleOrigin {
    Agent,
    ProviderReset,
}

/// Conversation events folded by `Context`.
#[derive(Debug, Clone)]
pub enum Transcript {
    /// The system prompt every later request goes out under, until the next.
    System {
        text: String,
    },
    /// A prompt opening a user turn of its own, under the id it carries.
    UserPrompt {
        turn: u64,
        text: String,
        voice: Voice,
    },
    /// A user line extending the newest turn: a steering line, or what exarch
    /// passes on.
    Steering {
        text: String,
        voice: Voice,
    },
    /// exarch's own words, extending the newest turn as steering does; no view
    /// shows them.
    Notice {
        text: String,
    },
    /// The host's brief, extending the newest turn as a notice does; no view shows it.
    Briefed {
        text: String,
    },
    /// A resume, opening a turn of its own: exarch's note, then what it passes
    /// on: what the agent still holds, and what others sent before the restart.
    Resumed {
        turn: u64,
        note: String,
        received: String,
    },
    /// The message's tool-call parts are the calls owed answers.
    AssistantMessage {
        /// This turn's id, minted by the log.
        turn: u64,
        message: ChatMessage,
        stop_reason: Option<String>,
        /// `None` where no signed thought can be in it.
        reply_author: Option<ReplyAuthor>,
    },
    /// The call about to enter `run_shell`.
    ToolDispatched {
        id: String,
    },
    ToolResult(ToolResult),
    /// A picture the active call viewed.
    Looked {
        path: String,
        picture: Picture,
    },
    /// A picture that came with the message before it.
    Attached(Picture),
    /// Gists over stretches of turns, taken whole: see
    /// [`context::RecordedGist`].
    Gisted {
        gists: NonEmpty<RecordedGist>,
    },
    /// From turn `from` on every gist that waited is shown, and all is sent anew.
    Folded {
        from: u64,
    },
    /// `/rewind`: turn `anchor` and every turn after it are withdrawn.
    Rewound {
        anchor: u64,
    },
    /// `/clear`: every turn is withdrawn; the system prompt stays.
    Cleared,
}

/// Who spoke a user-voice message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Voice {
    Human,
    Wakeup,
    Peer,
    /// A report, output or model response passed through by exarch.
    Relay,
}

/// Agent operations recorded in the display and dispatch audit.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize, strum::IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "kebab-case")]
pub enum EnquiryAction {
    Spawn,
    New,
    Branch,
    Stop,
    Dismiss,
    Post,
    Schedule,
    Unschedule,
    Reply,
    Pin,
    Unpin,
    Gist,
    Look,
    McpCall,
    Config,
    Give,
}

impl EnquiryAction {
    #[must_use]
    pub fn verb(self) -> &'static str {
        self.into()
    }
}

/// Events drawn by the view fold but absent from the transcript.
///
/// Field shapes here are this parcel's own choice: they carry each fact's
/// "data half" in a form the log can round-trip, never the mark
/// tree a `card` field renders (recomputed by the view fold), with two
/// exceptions this parcel decided on the same rule — `Observation` and
/// `Card` carry the whole fact because there is no other durable trace of it
/// once the mark tree is drawn.  A `Change` carries its diff already cut at
/// the source, never the bytes it was taken from.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewEvent {
    /// The `thinking` tool's thought.
    Thinking { text: String },
    ToolCall {
        tool: String,
        cmd: String,
        summary: Option<String>,
    },
    HarnessCall {
        verb: EnquiryAction,
        subject: Option<String>,
        /// The outcome, reply or reason for refusal.
        outcome: Result<String, String>,
    },
    /// A skill that a script loaded; no act, so no evidence.
    Skill { name: String },
    /// The call outcome; [`Transcript::ToolResult`] holds the text.
    Verdict { call: BlockId, verdict: Verdict },
    /// A child's landed line.  No body: the reply is a value on the child's own
    /// agent, fetched with `` exarch-agents `await ``, never copied into the parent's
    /// scrollback.
    SubagentDone {
        name: String,
        outcome: Status<()>,
        elapsed_ms: u64,
    },
    /// A fact core observed, carried in its total encoding — the
    /// one display content the protocol records cannot supply.
    Observation {
        value: FOValue,
        /// Surfaced by a loose worker, so no call's.
        deferred: bool,
    },
    /// A change to one file from a write or edit.
    Change {
        change: Change,
        /// Surfaced by a loose worker, so no call's.
        deferred: bool,
    },
    /// A render document a ral kit composed for the `surface` builtin: the
    /// mark tree *is* the fact here, so unlike the other records in
    /// this list it is what gets recorded, as the typed card itself.
    Card { card: Card },
    Done {
        id: u64,
        title: String,
        elapsed_ms: u64,
        #[serde(with = "ral_core::data::datum::as_datum")]
        outcome: ral_core::fact::Done,
    },
    /// What `/context` or `/status` read, drawn when it was asked.
    Readout { card: Card },
}

/// Evidence and diagnostics; no fold derives state from it.
///
/// `Error`, `Nudge`, and `ProviderError` are each the one record their
/// dual-write sites emit for a single fact.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Forensic {
    EngineDisconnected {
        #[serde(with = "ral_core::data::datum::as_datum")]
        cause: ral_core::carrier::Disconnect,
    },
    EngineReplacing {
        #[serde(with = "ral_core::data::datum::as_datum")]
        cause: ral_core::carrier::Disconnect,
    },
    /// An engine this agent stopped using ended without certified teardown.
    TeardownFailed {
        failure: String,
    },
    /// The meta half of taking a turn: the shape the request goes out under,
    /// sampling and upstreams both.  `turn` is the id the request will produce,
    /// so a retaken request shows the same one twice.
    TurnStarted {
        turn: u64,
        tuning: Tuning,
        /// The upstreams the request asked for, as the selection holds them —
        /// not the one that answered, which is `UsageDelta::provider`.
        #[serde(skip_serializing_if = "Option::is_none")]
        via: Option<UpstreamList>,
    },
    /// One call's usage, with who answered it where the backend says: the
    /// response's generation id and the upstream provider it was served by.
    UsageDelta {
        usage: Usage,
        #[serde(skip_serializing_if = "Option::is_none")]
        generation: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    /// Ctrl-C or Esc mid-turn.
    Cancelled,
    /// A diagnostic for the user alone — never reaches the model.
    Error {
        text: String,
    },
    /// The agent steering itself: a repair spends the consecutive-repair budget, a
    /// standing-condition reminder spends nothing.
    Nudge {
        cause: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        spent: Option<RepairBudget>,
    },
    ProviderError {
        error: ProviderError,
    },
    /// The first failure of a request that is made again.
    Retried {
        error: ProviderError,
    },
    /// An operational note the attend loop issued — the model never saw it.
    SystemNote {
        text: String,
    },
    /// A worker policy removed after nobody observed it; `cause` is
    /// `retention`, the one policy left.
    Reap {
        title: String,
        cause: String,
    },
    /// Idle top-level bindings the ledger unset at a ready boundary;
    /// `idle_calls` is parallel to `names`.
    Prune {
        names: Vec<String>,
        idle_calls: Vec<u64>,
    },
}

/// The next action prepared for the root agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    Continue,
    Prompt(String),
}

impl Stage {
    pub const CONTINUE_PROMPT: &str = "Carry on where you left off.";

    #[must_use]
    pub fn seed(&self) -> (SeedKind, &str) {
        match self {
            Self::Continue => (SeedKind::Continue, Self::CONTINUE_PROMPT),
            Self::Prompt(prompt) => (SeedKind::Prompt, prompt.as_str()),
        }
    }
}

/// The rows of a line that carry no fact: what a decision may take beside it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideRow {
    Display(ViewEvent),
    Forensic(Forensic),
}

/// Who may post without a decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalSender {
    Human,
    Surface,
    /// What the agent's server says, moving its cursor; without one it listens no more.
    Server {
        cursor: Option<String>,
    },
    Command(AgentCommand),
    Answer {
        done: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalPost {
    pub sender: LocalSender,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
}

/// One sharing of a folder, from its beginning on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedFolder {
    pub name: String,
    /// Its path, as [`ral_core::path::to_text`] gives it.
    pub folder: String,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<Proof>,
}

/// Evidence about access to a withdrawn folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// Nothing of the exarchate reaches it.
    Gone,
    /// No program reaches it; the machine's own system may hold it until the machine stops.
    Vacated,
    Readable,
}

/// The result of a [`FolderChange`], with folders indexed by [`Brief::folders`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FolderOutcome {
    Shared(usize),
    Withdrawn(usize),
    Refused(String),
    /// Nothing changed: `by`, left running, may hold it.
    Busy {
        folder: usize,
        by: String,
    },
    /// The change is not confirmed, so the exarchate ends.
    Ended {
        why: String,
        /// Why its shells were not seen to stop; `None` if they were.
        unseen: Option<String>,
        adding: Option<String>,
    },
}

/// The folder brief for an agent, with every sharing in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Brief {
    pub brief: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<RecordedFolder>,
    /// Of the change that this line takes; `None` where the exarchate begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<FolderOutcome>,
    /// The profile that an app shares its folders under; `None` where no app began it or the app's
    /// grants are its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Profile>,
}

/// One of the two config files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Datum, ral_core::ty::Typed)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFile {
    Project,
    Global,
}

/// A change of a config file that an agent asks for, as every window shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    /// The model that asks.
    pub model: String,
    pub of: ConfigFile,
    /// Where that file is.
    pub file: String,
    /// The text that it had, and the one that a yes writes.
    pub was: String,
    pub text: String,
    /// What that does, in exarch's words.
    pub does: Vec<String>,
    /// Why, in the agent's.
    pub rationale: String,
}

impl fmt::Display for ConfigFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Project => "this project's config.ral",
            Self::Global => "your global config.ral",
        })
    }
}

/// The control rows one agent writes alone; see [`Control`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalControl {
    JobOpened,
    JobSettled { job: JobId, stopped: bool },
    Stopped,
    Posted(LocalPost),
    Taken { posts: NonEmpty<PostId> },
    Withdrawn { posts: NonEmpty<PostId> },
    Scheduled { label: String, schedule: Schedule },
    Unscheduled { label: String },
    ModelChanged { selected: ModelSelection },
    Pinned { key: String, card: Option<Card> },
    Proposed(Option<Box<Proposal>>),
    Briefed(Brief),
    WindowNarrowed { model: String, context_window: u64 },
    EngineMade(RemoteEngine),
    Sandboxed(#[serde(with = "ral_core::data::datum::as_datum")] Sandbox),
    Asked { window: Token, action: u64 },
}

/// The transcript rows one agent writes alone; see [`Transcript`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalTranscript {
    System {
        text: String,
    },
    UserPrompt {
        turn: u64,
        text: String,
        voice: Voice,
    },
    Steering {
        text: String,
        voice: Voice,
    },
    Notice {
        text: String,
    },
    Briefed {
        text: String,
    },
    AssistantMessage {
        turn: u64,
        #[serde(with = "message")]
        message: ChatMessage,
        stop_reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reply_author: Option<ReplyAuthor>,
    },
    ToolDispatched {
        id: String,
    },
    ToolResult(ToolResult),
    Looked {
        path: String,
        picture: Picture,
    },
    Attached(Picture),
    Gisted {
        gists: NonEmpty<RecordedGist>,
    },
    Folded {
        from: u64,
    },
    Rewound {
        anchor: u64,
    },
}

/// Rows an emitter may write.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authored {
    Transcript(LocalTranscript),
    Side(SideRow),
}

/// One row of a local line.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalRow {
    Control(LocalControl),
    Authored(Authored),
}

macro_rules! from {
    ($($from:ty => $into:ty: $wrap:path),* $(,)?) => {$(
        impl From<$from> for $into {
            fn from(value: $from) -> Self {
                $wrap(value.into())
            }
        }
    )*};
}

from!(
    ViewEvent => SideRow: SideRow::Display,
    Forensic => SideRow: SideRow::Forensic,
    SideRow => Authored: Authored::Side,
    LocalTranscript => Authored: Authored::Transcript,
    Authored => LocalRow: LocalRow::Authored,
    LocalControl => LocalRow: LocalRow::Control,
);

impl From<LocalSender> for Sender {
    fn from(sender: LocalSender) -> Self {
        match sender {
            LocalSender::Human => Self::Human,
            LocalSender::Surface => Self::Surface,
            LocalSender::Server { .. } => Self::Server,
            LocalSender::Command(command) => Self::Command(command),
            LocalSender::Answer { done } => Self::Answer { done },
        }
    }
}

impl From<LocalPost> for Post {
    fn from(post: LocalPost) -> Self {
        Self {
            sender: post.sender.into(),
            text: post.text,
            pictures: post.pictures,
        }
    }
}

impl From<LocalControl> for Control {
    fn from(control: LocalControl) -> Self {
        match control {
            LocalControl::JobOpened => Self::JobOpened,
            LocalControl::JobSettled { job, stopped } => Self::JobSettled { job, stopped },
            LocalControl::Stopped => Self::Stopped,
            LocalControl::Posted(post) => Self::Posted(post.into()),
            LocalControl::Taken { posts } => Self::Taken { posts },
            LocalControl::Withdrawn { posts } => Self::Withdrawn { posts },
            LocalControl::Scheduled { label, schedule } => Self::Scheduled { label, schedule },
            LocalControl::Unscheduled { label } => Self::Unscheduled { label },
            LocalControl::ModelChanged { selected } => Self::ModelChanged { selected },
            LocalControl::Pinned { key, card } => Self::Pinned { key, card },
            LocalControl::Proposed(proposal) => Self::Proposed(proposal),
            LocalControl::Briefed(brief) => Self::Briefed(brief),
            LocalControl::WindowNarrowed {
                model,
                context_window,
            } => Self::WindowNarrowed {
                model,
                context_window,
            },
            LocalControl::EngineMade(engine) => Self::EngineMade(engine),
            LocalControl::Sandboxed(sandbox) => Self::Sandboxed(sandbox),
            LocalControl::Asked { window, action } => Self::Asked { window, action },
        }
    }
}

impl From<LocalTranscript> for Transcript {
    fn from(transcript: LocalTranscript) -> Self {
        match transcript {
            LocalTranscript::System { text } => Self::System { text },
            LocalTranscript::UserPrompt { turn, text, voice } => {
                Self::UserPrompt { turn, text, voice }
            }
            LocalTranscript::Steering { text, voice } => Self::Steering { text, voice },
            LocalTranscript::Notice { text } => Self::Notice { text },
            LocalTranscript::Briefed { text } => Self::Briefed { text },
            LocalTranscript::AssistantMessage {
                turn,
                message,
                stop_reason,
                reply_author,
            } => Self::AssistantMessage {
                turn,
                message,
                stop_reason,
                reply_author,
            },
            LocalTranscript::ToolDispatched { id } => Self::ToolDispatched { id },
            LocalTranscript::ToolResult(result) => Self::ToolResult(result),
            LocalTranscript::Looked { path, picture } => Self::Looked { path, picture },
            LocalTranscript::Attached(picture) => Self::Attached(picture),
            LocalTranscript::Gisted { gists } => Self::Gisted { gists },
            LocalTranscript::Folded { from } => Self::Folded { from },
            LocalTranscript::Rewound { anchor } => Self::Rewound { anchor },
        }
    }
}

impl From<SideRow> for Record {
    fn from(row: SideRow) -> Self {
        match row {
            SideRow::Display(display) => Self::Display(display),
            SideRow::Forensic(forensic) => Self::Forensic(forensic),
        }
    }
}

impl From<Authored> for Record {
    fn from(row: Authored) -> Self {
        match row {
            Authored::Transcript(transcript) => Self::Transcript(transcript.into()),
            Authored::Side(row) => row.into(),
        }
    }
}

impl From<LocalRow> for Record {
    fn from(row: LocalRow) -> Self {
        match row {
            LocalRow::Control(control) => Self::Control(control.into()),
            LocalRow::Authored(row) => row.into(),
        }
    }
}

/// The newest turn and record size when the session resumed.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resumed {
    pub turn: u64,
    pub bytes: u64,
}

/// What an agent does that no line says: it goes into [`crate::exarchate::Live`] and
/// never reaches the log.
///
/// Disjoint from [`Recorded`] by construction, so journaling a delta is a type
/// error.
#[derive(Debug)]
pub enum Transient {
    Token(String),
    /// A live reasoning token.
    Thinking(String),
    State(AgentState),
    /// Ends a request, after what it logs, and a failed attempt: texts unfinished
    /// then are dropped, since no line will bear them.
    Boundary,
    /// The end of its life: why, why it could not record, if so, and what went wrong.
    Died {
        reason: Cause,
        fault: Option<String>,
        failures: Vec<String>,
    },
    /// The agent's shell has fallen silent, or its link has ended; or it is heard again.
    ShellSilent(bool),
}

/// One tool result as the model sees it: the rendered, per-section-capped
/// string, never the raw stdout or stderr bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    pub id: String,
    pub content: String,
}

/// Why the work in hand is ending with no real assistant reply: decides whether it
/// is owed a capstone, and whether it earns a `Forensic::Cancelled`
/// breadcrumb.
#[derive(Clone)]
pub enum QuiesceReason {
    /// `said` is the prose of an answer stopped as it came, blank for none. A dismissal has
    /// told already why it ends.
    Cancelled {
        said: String,
        dismissed: bool,
    },
    Aborted,
    /// A sub-agent replied without a closing assistant message.
    Replied,
    Restarted,
    Engine(String),
}

/// Recorded use of the consecutive-repair budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairBudget {
    pub used: u32,
    pub max: u32,
}

/// A record's place in the log: its commit (the line it was appended in,
/// counted from 1) and its index there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seq {
    // Declaration order is the derived lexicographic order.
    commit: u64,
    index: usize,
}

impl Seq {
    pub(crate) fn new(commit: u64, index: usize) -> Self {
        Self { commit, index }
    }

    pub fn commit(self) -> u64 {
        self.commit
    }

    pub fn index(self) -> usize {
        self.index
    }
}

/// How far a reader has come through one log: the last commit it read, by
/// its number and the byte its line ends at.
/// Cursors of one log are ordered as their commits.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub commit: u64,
    pub end: u64,
}

impl Cursor {
    /// The head of the log, before its first commit.
    pub fn start() -> Self {
        Self::default()
    }

    /// The cursor from which the line containing `locus` is read first.
    pub fn before(locus: &Locus) -> Self {
        Self {
            commit: locus.seq.commit() - 1,
            end: locus.bytes.start,
        }
    }

    /// The number the log's next commit carries.
    pub fn next(self) -> u64 {
        self.commit + 1
    }
}

/// The first 64 bits of a commit's blake3, as 16 lowercase hex digits.
/// Guards against damage, not an editor who can rewrite the sum too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checksum(u64);

impl Checksum {
    fn of(bytes: &[u8]) -> Self {
        let &[a, b, c, d, e, f, g, h, ..] = blake3::hash(bytes).as_bytes();
        Self(u64::from_be_bytes([a, b, c, d, e, f, g, h]))
    }
}

impl fmt::Display for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// A record's [`Seq`], byte range and [`Checksum`]. With the sum, a stale range fails
/// instead of reading a neighbour.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct Locus {
    seq: Seq,
    bytes: Range<u64>,
    sum: Checksum,
}

impl Locus {
    /// A locus with no file behind it, for folds that never read back.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn placeholder(seq: Seq) -> Self {
        Self {
            seq,
            bytes: 0..0,
            sum: Checksum::of(&[]),
        }
    }

    pub fn seq(&self) -> Seq {
        self.seq
    }
    pub fn bytes(&self) -> Range<u64> {
        self.bytes.clone()
    }
    pub fn sum(&self) -> Checksum {
        self.sum
    }
}

/// One agent's slice of a line, retaining the whole line's loci.
#[derive(Debug, Clone)]
#[must_use]
pub struct Commit(NonEmpty<Recorded<Record>>);

impl Commit {
    #[cfg(any(test, feature = "test-util"))]
    pub fn placeholder(agent: AgentId, number: u64, records: NonEmpty<Record>) -> Self {
        let stamp = |index, record| {
            Recorded::new(
                agent,
                Locus::placeholder(Seq::new(number, index)),
                0,
                record,
            )
        };
        Self(NonEmpty {
            first: stamp(0, records.first),
            rest: (1..)
                .zip(records.rest)
                .map(|(index, record)| stamp(index, record))
                .collect(),
        })
    }

    pub fn agent(&self) -> AgentId {
        self.0.first.agent()
    }
    pub fn number(&self) -> u64 {
        self.0.first.locus().seq().commit()
    }
    pub fn bytes(&self) -> Range<u64> {
        self.0.first.locus().bytes()
    }
    pub fn at_unix_ms(&self) -> u64 {
        self.0.first.at_unix_ms()
    }
    pub fn records(&self) -> &NonEmpty<Recorded<Record>> {
        &self.0
    }
    /// Whether it logs an answer, whose unfinished texts are no more.
    pub(crate) fn answers(&self) -> bool {
        (self.0.iter()).any(|record| {
            matches!(
                record.value(),
                Record::Transcript(Transcript::AssistantMessage { .. })
            )
        })
    }
    #[cfg(test)]
    pub(crate) fn values(&self) -> Vec<&Record> {
        self.0.iter().map(Recorded::value).collect()
    }
    pub fn into_records(self) -> NonEmpty<Recorded<Record>> {
        self.0
    }
}

/// A committed record: its [`Locus`], commit time, and value.
#[derive(Debug, Clone)]
#[must_use]
pub struct Recorded<R> {
    agent: AgentId,
    locus: Locus,
    at_unix_ms: u64,
    value: R,
}

impl<R> Recorded<R> {
    pub(crate) fn new(agent: AgentId, locus: Locus, at_unix_ms: u64, value: R) -> Self {
        Self {
            agent,
            locus,
            at_unix_ms,
            value,
        }
    }

    pub fn agent(&self) -> AgentId {
        self.agent
    }

    pub fn locus(&self) -> &Locus {
        &self.locus
    }

    pub fn at_unix_ms(&self) -> u64 {
        self.at_unix_ms
    }

    fn with_value<T>(&self, value: T) -> Recorded<T> {
        Recorded::new(self.agent, self.locus.clone(), self.at_unix_ms, value)
    }

    pub fn value(&self) -> &R {
        &self.value
    }

    pub fn into_value(self) -> R {
        self.value
    }
}

/// A call in the view fold's memo, named by the [`Seq`] of the record that
/// made it.
///
/// A result patch carries its call's `BlockId`, and the fold tolerates a
/// patch whose target it does not hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockId(Seq);

impl BlockId {
    pub(crate) fn new(seq: Seq) -> Self {
        Self(seq)
    }

    pub fn seq(self) -> Seq {
        self.0
    }
}

#[cfg(all(test, unix))]
pub(crate) use testkit::read_last_line;
#[cfg(test)]
pub(crate) use testkit::{fixture_dir, read_records};

/// Helpers for record tests that access host directories.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod testkit {
    #[cfg(unix)]
    use super::Line;
    use super::{Cursor, Record, Recorded, log};
    use ral_core::own::OwnDir;
    use std::fs::File;
    use std::path::Path;

    /// A directory for the fixtures that name one and make nothing in it: a
    /// birth's log directory, a bare context's sessions.  It is the host's
    /// temp directory, held.
    pub(crate) fn fixture_dir() -> OwnDir {
        OwnDir::temp_for_test().expect("the temp directory is held")
    }

    pub(crate) fn read_records(path: &Path) -> std::io::Result<Vec<Record>> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut records = Vec::new();
        for line in log::read_lines(file, path, Cursor::start(), len)? {
            records.extend(line?.records().into_iter().map(Recorded::into_value));
        }
        Ok(records)
    }

    /// The last line of the log at `path`.
    #[cfg(unix)]
    pub(crate) fn read_last_line(path: &Path) -> std::io::Result<Line> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut last = None;
        for line in log::read_lines(file, path, Cursor::start(), len)? {
            last = Some(line?.line().clone());
        }
        last.ok_or_else(|| std::io::Error::other("the log holds no line"))
    }
}
