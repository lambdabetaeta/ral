//! The model fold: the provider-facing projection built off the [`Transcript`]
//! records of `record.jsonl` — the same `step`, whether it is applied inline
//! on the attend thread after append, or during scan.
//!
//! One structure, one fold, everything else a projection. [`Context`] holds a
//! [`Tree`] of turns and of the gists over them: a turn is either *here*, its
//! records in memory, or *gone*, with the byte ranges of the log that hold
//! them. The context sent to the provider, its weight and the copied lines are
//! all pure functions of it.
//!
//! [`Control`](super::Control), [`ViewEvent`](super::ViewEvent) and [`Forensic`](super::Forensic) pass
//! through untouched: this fold projects the protocol subsequence alone.
//!
//! A gist replaces covered turns in requests; the original turns can still be read.
//! Rewound turns leave the tree; only the log keeps them, for people.
//! A `mnemon` helper's ids go on from its actor's.

mod copied;
mod fold;
mod outline;
mod render;
mod span;
mod state;
mod transcript;
mod tree;

pub(crate) use fold::{completion, fold_transcripts, quiesce_rows, transcript_witness};
pub(crate) use outline::{Outline, OutlineRow};
pub use span::Span;
pub use transcript::{
    Entry, GrepHits, Hit, NodeKind, Speaker, TranscriptMessage, TranscriptPart, TranscriptTurn,
};
pub use tree::{Author, RecordedGist};

use super::{AgentId, Locus, Record, Recorded, Refusal, Transcript, Voice, or_a_picture};
use crate::card::{self, Card, Field, FieldVal, Mark, Role};
use crate::failure::ContextFailure;
use crate::provider::{ReplyAuthor, keep_thoughts};
use crate::record::recover::instant;
use genai::chat::{ChatMessage, ContentPart, ToolResponse};
use ral_core::own::OwnDir;
use state::State;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use tree::{Node, Tree};

/// Turn kind, fixed when it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A prompt by a person.
    Person,
    /// A message from another agent, a worker, a wakeup, or exarch, including on resume.
    Message,
    /// A reply of the agent's.
    Own,
}

/// What summaries have done to a context, and have yet to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summaries {
    /// Turns under a shown gist in the agent's words.
    pub replaced: usize,
    /// Turns under shown copied lines.
    pub truncated: usize,
    /// Gists of the agent's that wait to be shown.
    pub prepared: usize,
    /// By how many hundredths what is shown is smaller than all its turns.
    pub smaller: usize,
}

/// The one line a view draws for a node the context shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub span: Span,
    pub kind: NodeKind,
    pub label: String,
    pub bytes: usize,
}

#[derive(Clone)]
pub struct Context {
    agent: AgentId,
    /// Reading a range of the `record.jsonl` still being appended to is safe: a
    /// reader gets a [`Locus`] only once its whole record is written.
    dir: OwnDir,
    tree: Tree,
    /// The highest turn id given out, one left behind at a birth included.
    last: u64,
    state: State,
    /// The prompt every request goes out under; empty until the first
    /// [`Transcript::System`].
    system: Arc<str>,
    /// When the agent began, sent ahead of every turn: no node of the tree, so
    /// no edit or view meets it.
    began: Option<ChatMessage>,
    /// Transcript records folded.
    len: usize,
    answered_at: Option<u64>,
    /// The model's answers since a person spoke, in the day that began at `day`.
    answers: u32,
    day: u64,
    fuse: u32,
}

/// The most answers of the model that a listener gives in a day, counted from the first of them.
const FUSE: u32 = 50_000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// One turn: a prompt (or a resume's opening), or the assistant message, the
/// tool results it called for and any steering before the next request.
#[derive(Clone)]
struct Turn {
    id: u64,
    /// The agent that recorded it.
    agent: AgentId,
    kind: Kind,
    /// Its first and last record's times, in Unix milliseconds.
    ran: (u64, u64),
    /// A prompt, clipped to [`COPIED_BYTES`]; else the reply's opening line.
    opening: String,
    /// Serialised bytes of its messages without thoughts.
    bytes: usize,
    body: Body,
}

/// Storage for one turn's records.
#[derive(Clone)]
enum Body {
    Here {
        records: Vec<Recorded<Transcript>>,
    },
    /// Under a shown gist.
    Gone {
        at: Vec<Locus>,
    },
}

impl Turn {
    /// The records this turn holds in memory; empty once it has gone.
    fn records(&self) -> &[Recorded<Transcript>] {
        match &self.body {
            Body::Here { records } => records,
            Body::Gone { .. } => &[],
        }
    }

    fn reply_author(&self) -> Option<&ReplyAuthor> {
        let Transcript::AssistantMessage { reply_author, .. } = self.records().first()?.value()
        else {
            return None;
        };
        reply_author.as_ref()
    }
}

fn message_bytes(messages: &[ChatMessage]) -> usize {
    messages.iter().map(crate::picture::message_bytes).sum()
}

/// The record's contribution to the turn's byte count.
fn weight(protocol: &Transcript) -> usize {
    let mut messages = chat_messages(protocol);
    for message in &mut messages {
        keep_thoughts(message, 0);
    }
    message_bytes(&messages)
}

/// Messages for a turn. Pictures looked at follow the last tool result to keep results contiguous.
fn resident_messages(records: &[Recorded<Transcript>]) -> Vec<ChatMessage> {
    let is_answer = |record: &Recorded<_>| matches!(record.value(), Transcript::ToolResult(_));
    let answered = records
        .iter()
        .rposition(is_answer)
        .map_or(0, |last| last + 1);
    let (batch, after) = records.split_at(answered);
    let (pictures, batch): (Vec<_>, Vec<_>) = batch.iter().partition(|record| is_picture(record));
    batch
        .into_iter()
        .chain(pictures)
        .chain(after)
        .flat_map(|recorded| chat_messages(recorded.value()))
        .collect()
}

fn is_picture(record: &Recorded<Transcript>) -> bool {
    matches!(record.value(), Transcript::Looked { .. })
}

impl Context {
    fn new(agent: AgentId, dir: OwnDir) -> Self {
        Self {
            agent,
            dir,
            tree: Tree::default(),
            last: 0,
            state: State::default(),
            system: Arc::default(),
            began: None,
            len: 0,
            answered_at: None,
            answers: 0,
            day: 0,
            fuse: FUSE,
        }
    }

    /// The context a newborn's own `rows` open, after the turns of `actor`
    /// when it inherits them.
    ///
    /// # Errors
    /// Names the first row no live session could have written there.
    pub(crate) fn born<'a>(
        agent: AgentId,
        dir: OwnDir,
        rows: impl IntoIterator<Item = &'a Recorded<Record>>,
        actor: Option<&Self>,
        began: Option<&str>,
    ) -> Result<Self, Refusal> {
        let mut context = Self::new(agent, dir);
        context.began = began.map(|at| {
            ChatMessage::system(format!(
                "This agent began at {at}. That was then: ask `date` for the present time."
            ))
        });
        if let Some(actor) = actor {
            // A turn still owing tool results stays behind.
            let open = actor.current_turn().filter(|_| !actor.is_ready());
            context.tree = actor.tree.inherited(open);
            context.last = actor.last;
        }
        fold_transcripts(&mut context, rows)?;
        Ok(context)
    }

    pub(crate) fn dir(&self) -> &OwnDir {
        &self.dir
    }

    pub(super) fn agent(&self) -> AgentId {
        self.agent
    }

    /// The prompt every request goes out under.
    #[must_use]
    pub fn system(&self) -> &Arc<str> {
        &self.system
    }

    /// The newest turn's id — what a tool result's `TURN:` stamp names, and
    /// the turn a steering line or a continuation extends.
    pub fn current_turn(&self) -> Option<u64> {
        self.tree.newest().map(|turn| turn.id)
    }

    /// Whether a listener has given all its answers: only a person's word or `/clear` undoes it.
    pub(crate) fn blown(&self) -> bool {
        self.answers >= self.fuse
    }

    #[cfg(test)]
    pub(crate) fn fresh_for_test(agent: AgentId) -> Self {
        Self::new(agent, crate::record::fixture_dir())
    }

    #[cfg(test)]
    pub(crate) fn set_fuse(&mut self, fuse: u32) {
        self.fuse = fuse;
    }

    fn count_answer(&mut self, at: u64) {
        if self.answers == 0 || !self.blown() && at.saturating_sub(self.day) >= DAY_MS {
            (self.day, self.answers) = (at, 0);
        }
        self.answers = self.answers.saturating_add(1);
    }

    /// The pictures looked at in the newest turn, which every request carries.
    pub(crate) fn newest_pictures(&self) -> usize {
        (self.tree.newest()).map_or(0, |turn| {
            turn.records().iter().filter(|r| is_picture(r)).count()
        })
    }

    /// When the newest reply was recorded, in Unix milliseconds; `None` if what
    /// it answered has since been folded or cut, or none is this agent's own.
    pub(crate) fn answered_at(&self) -> Option<u64> {
        self.answered_at
    }

    /// Whether there is a newest turn for a line to extend: only an own one,
    /// under no gist, takes further records.
    pub(crate) fn extensible(&self) -> bool {
        self.tree
            .growable()
            .is_some_and(|turn| turn.agent == self.agent)
    }

    /// The newest prompt's id: what the work in hand answers.
    #[cfg(test)]
    pub fn current_prompt(&self) -> Option<u64> {
        self.tree
            .turns()
            .rfind(|turn| turn.kind != Kind::Own)
            .map(|turn| turn.id)
    }

    /// When the turns of `of` ran: the one line a gist carries. In UTC, so
    /// that it is a function of the record and never changes once sent.
    pub(crate) fn when(&self, of: Span) -> String {
        self.tree
            .ran(of)
            .and_then(|(from, to)| Some(crate::clock::range(instant(from)?, instant(to)?)))
            .unwrap_or_else(|| "at unrecorded times".into())
    }

    /// The id the next prompt or assistant message takes, minted here and
    /// never chosen by a caller.
    pub(crate) fn next_id(&self) -> u64 {
        self.last.saturating_add(1)
    }

    /// The newest brief that the agent is still sent.
    pub(crate) fn briefed(&self) -> Option<&str> {
        let turns = self.tree.shown().filter_map(|node| match node {
            Node::Turn(turn) => Some(turn.records()),
            Node::Gist(..) => None,
        });
        turns.flatten().fold(None, |told, row| {
            let Transcript::Briefed { text } = row.value() else {
                return told;
            };
            Some(text.as_str())
        })
    }

    /// Whether a gist is yet to be shown.
    pub(crate) fn any_waiting(&self) -> bool {
        self.tree.any_waiting()
    }

    /// The nodes the context shows, in order.
    pub(crate) fn rows(&self) -> Vec<Row> {
        self.tree
            .shown()
            .map(|node| {
                let (kind, label, bytes) = match node {
                    Node::Turn(turn) => (turn.kind.into(), opening_line(&turn.opening), turn.bytes),
                    Node::Gist(span, gist) => {
                        let words = gist.showing().expect("a shown gist has words");
                        (
                            NodeKind::Gist,
                            format!("{} · {}", self.when(span), opening_line(&words.text)),
                            message_bytes(&[self.gist_message(span, words)]),
                        )
                    }
                };
                Row {
                    span: node.span(),
                    kind,
                    label,
                    bytes,
                }
            })
            .collect()
    }

    pub(crate) fn summaries(&self) -> Summaries {
        let under = |author| -> usize {
            let turns = self.tree.shown().filter_map(|node| match node {
                Node::Gist(span, gist) if gist.showing().is_some_and(|w| w.by == author) => {
                    Some(self.tree.within(span).count())
                }
                Node::Turn(_) | Node::Gist(..) => None,
            });
            turns.sum()
        };
        let prepared = (self.tree.waiting()).filter(|gist| gist.words().by == Author::Agent);
        let whole: usize = self.tree.turns().map(|turn| turn.bytes).sum();
        let left: usize = self.rows().iter().map(|row| row.bytes).sum();
        let saved = whole.saturating_sub(left) * 100;
        Summaries {
            replaced: under(Author::Agent),
            truncated: under(Author::Copied),
            prepared: prepared.count(),
            smaller: saved.checked_div(whole).unwrap_or(0),
        }
    }

    /// The `/context` card: a line to each node that is no reply, with the
    /// replies under it.
    pub(crate) fn card(&self) -> Card {
        let fields = self
            .rows()
            .chunk_by(|_, next| next.kind == NodeKind::Own)
            .map(|group| {
                let head = &group[0];
                let reach = group
                    .iter()
                    .fold(head.span, |reach, row| reach.hull(row.span));
                let bytes: usize = group.iter().map(|row| row.bytes).sum();
                // A lone gist's head already names all it reaches.
                let reach = if head.kind == NodeKind::Gist && reach == head.span {
                    String::new()
                } else {
                    format!("{reach} · ")
                };
                Field {
                    label: head.span.to_string(),
                    value: FieldVal::inline(vec![
                        card::Span::plain(head.label.clone()),
                        card::Span::new(Role::Muted, format!("  {reach}{} KB", bytes / 1024)),
                    ]),
                }
            })
            .collect();
        Card(vec![
            Mark::heading("context"),
            Mark::Fields { rows: fields },
        ])
    }
}

/// Prompt byte limit in copied lines.
const COPIED_BYTES: usize = 1000;

/// Character limit of the opening line in a view.
const OPENING_CHARS: usize = 50;

fn opening_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(OPENING_CHARS)
        .collect()
}

fn clipped(text: &str) -> String {
    text[..text.floor_char_boundary(COPIED_BYTES)].to_string()
}

/// A reply's label: the message's opening line, or — where a call opened the
/// message and no prose did — the intent that call declared.
fn message_label(message: &ChatMessage) -> String {
    let line = opening_line(message.content.first_text().unwrap_or_default());
    if line.is_empty() {
        opening_line(&message_intent(message))
    } else {
        line
    }
}

/// The intent a call-first message declared: the first tool call's `description`
/// argument — the one field a tool schema reserves for what the call is for.
fn message_intent(message: &ChatMessage) -> String {
    (message.content.iter())
        .filter_map(ContentPart::as_tool_call)
        .find_map(|call| call.fn_arguments.get("description")?.as_str())
        .unwrap_or_default()
        .to_string()
}

/// Nonempty, distinct call ids in the order they must be answered.
pub(crate) fn checked_call_ids(message: &ChatMessage) -> Result<VecDeque<String>, ContextFailure> {
    let mut seen = HashSet::new();
    message
        .content
        .iter()
        .filter_map(ContentPart::as_tool_call)
        .map(|call| {
            let id = &call.call_id;
            if id.is_empty() {
                Err(ContextFailure::EmptyCallId)
            } else if !seen.insert(id.as_str()) {
                Err(ContextFailure::RepeatedCallId(id.clone()))
            } else {
                Ok(id.clone())
            }
        })
        .collect()
}

/// The turn a record's messages join.
enum TurnPlacement {
    /// One it opens, under a fresh id.
    Opened {
        id: u64,
        kind: Kind,
        opening: String,
    },
    Newest,
}

/// Placement of any messages produced by `protocol`.
fn placement(protocol: &Transcript) -> Option<TurnPlacement> {
    let opened = |id, kind, opening| Some(TurnPlacement::Opened { id, kind, opening });
    match protocol {
        Transcript::UserPrompt {
            turn, text, voice, ..
        } => {
            let kind = match voice {
                Voice::Human => Kind::Person,
                Voice::Wakeup | Voice::Peer | Voice::Relay => Kind::Message,
            };
            opened(*turn, kind, clipped(or_a_picture(text)))
        }
        Transcript::Resumed { turn, note, .. } => opened(*turn, Kind::Message, clipped(note)),
        Transcript::AssistantMessage { turn, message, .. } => {
            opened(*turn, Kind::Own, message_label(message))
        }
        Transcript::Steering { .. }
        | Transcript::Notice { .. }
        | Transcript::Briefed { .. }
        | Transcript::ToolResult(_)
        | Transcript::Looked { .. }
        | Transcript::Attached(_) => Some(TurnPlacement::Newest),
        Transcript::System { .. }
        | Transcript::ToolDispatched { .. }
        | Transcript::Gisted { .. }
        | Transcript::Folded { .. }
        | Transcript::Rewound { .. }
        | Transcript::Cleared => None,
    }
}

fn chat_messages(protocol: &Transcript) -> Vec<ChatMessage> {
    match protocol {
        // It came with a picture, and a service refuses empty text.
        Transcript::UserPrompt { text, .. } | Transcript::Steering { text, .. }
            if text.trim().is_empty() =>
        {
            Vec::new()
        }
        Transcript::UserPrompt { text, .. } | Transcript::Steering { text, .. } => {
            vec![ChatMessage::user(text.clone())]
        }
        Transcript::Notice { text } | Transcript::Briefed { text } => {
            vec![ChatMessage::system(text.clone())]
        }
        Transcript::Resumed { note, received, .. } => {
            vec![
                ChatMessage::system(note.clone()),
                ChatMessage::user(received.clone()),
            ]
        }
        Transcript::AssistantMessage { message, .. } => vec![message.clone()],
        Transcript::ToolResult(result) => {
            vec![ChatMessage::from(ToolResponse::new(
                &result.id,
                &result.content,
            ))]
        }
        Transcript::Looked { path, picture } => vec![picture.message(Some(path))],
        Transcript::Attached(picture) => vec![picture.message(None)],
        Transcript::ToolDispatched { .. }
        | Transcript::System { .. }
        | Transcript::Gisted { .. }
        | Transcript::Folded { .. }
        | Transcript::Rewound { .. }
        | Transcript::Cleared => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
