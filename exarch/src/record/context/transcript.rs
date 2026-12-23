//! What the `exarch-context` verbs read: the nodes of the tree, and turns as
//! they were, read back from the run log where a fold has let them go — each
//! record checked against its [`Locus`] sum before it is parsed.

use super::tree::{Gist, Node};
use super::{Body, Context, Kind, Span, Turn, opening_line, resident_messages};
use crate::failure::{ContextFailure, RecordReadFailure};
use crate::provider::tools::{COMMAND, RAL_TOOL};
use crate::record::log::LocusReader;
use crate::record::{AgentId, Locus, RECORD, Recorded, Transcript};
use genai::chat::{Binary, BinarySource, ChatMessage, ChatRole, ContentPart, CustomPart, ToolCall};
use ral_core::data::datum::UnsignedInt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use strum::{IntoStaticStr, VariantArray};

/// The most turns one read gives.
const READ_TURNS: usize = 20;

/// Hits one search answers with; `total` still counts them all.
const GREP_HITS: usize = 100;

/// What a hit's line is clipped to, in bytes.
const GREP_TEXT_BYTES: usize = 200;

/// What a node is, as the verbs tell it.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, IntoStaticStr, VariantArray,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "kebab-case")]
pub enum NodeKind {
    Gist,
    /// A gist whose newest words the context does not show yet.
    Waits,
    Person,
    Message,
    Own,
}

impl From<Kind> for NodeKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Person => Self::Person,
            Kind::Message => Self::Message,
            Kind::Own => Self::Own,
        }
    }
}

/// One node of `list` or `open`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub span: Span,
    pub kind: NodeKind,
    /// An estimate, of the turns the node stands for.
    pub tokens: UnsignedInt<u64>,
    /// The gist, or the start of the turn's first line.
    pub text: String,
}

/// One line of a turn or of a gist that matched a search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The turn or the gist the line stands in.
    pub span: Span,
    pub kind: NodeKind,
    /// The innermost gist over it.
    pub under: Option<Span>,
    /// 1-based, within that message's or that gist's searched text.
    pub line: UnsignedInt<usize>,
    pub text: String,
}

/// `hits` is capped; `total` is the true count, so a model reading a large
/// one knows to narrow rather than to page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub total: UnsignedInt<usize>,
}

/// One turn read back.
#[derive(Clone, Debug)]
pub struct TranscriptTurn {
    pub turn: UnsignedInt<u64>,
    pub kind: NodeKind,
    pub messages: Vec<TranscriptMessage>,
}

/// A message's role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Speaker {
    System,
    User,
    Assistant,
    Tool,
}

impl From<&ChatRole> for Speaker {
    fn from(role: &ChatRole) -> Self {
        match role {
            ChatRole::System => Self::System,
            ChatRole::User => Self::User,
            ChatRole::Assistant => Self::Assistant,
            ChatRole::Tool => Self::Tool,
        }
    }
}

/// One [`genai::chat::ChatMessage`] as the model actually saw it, narrowed
/// to [`TranscriptPart`]s rather than the provider's raw content parts.
#[derive(Clone, Debug)]
pub struct TranscriptMessage {
    pub role: Speaker,
    pub parts: Vec<TranscriptPart>,
}

/// One arm per [`genai::chat::ContentPart`] variant.
///
/// Holds only what a reader may usefully narrow into — never a serialization
/// of the provider's own struct. `ThoughtSignature` has no arm here: it
/// produces no part.
#[derive(Clone, Debug)]
pub enum TranscriptPart {
    Text {
        content: String,
    },
    /// The ral tool call itself: `tool` is always `"ral"` and `source` the
    /// script that ran, when the call is exarch's one tool; for any other
    /// tool, `source` is empty and `keys` names its arguments instead of
    /// their values.
    Program {
        tool: String,
        source: String,
        keys: Vec<String>,
    },
    Result {
        content: String,
    },
    Reasoning {
        content: String,
    },
    /// Metadata only — a base64 payload is never something a reader can
    /// narrow into, so it never crosses this boundary.
    Binary {
        content_type: String,
        name: String,
        bytes: UnsignedInt<usize>,
    },
    Custom {
        provider: String,
        model: String,
    },
}

/// The turns a fold has let go, read back from the run log, which is opened at
/// the first of them.
struct Log<'a> {
    context: &'a Context,
    reader: Option<LocusReader>,
}

impl Log<'_> {
    fn messages(&mut self, turn: &Turn) -> Result<Vec<ChatMessage>, ContextFailure> {
        match &turn.body {
            Body::Here { records } => Ok(resident_messages(records)),
            Body::Gone { at } => self
                .read(turn.agent, at)
                .map(|records| resident_messages(&records))
                .map_err(|cause| self.refusal(turn, cause)),
        }
    }

    fn read(
        &mut self,
        agent: AgentId,
        at: &[Locus],
    ) -> Result<Vec<Recorded<Transcript>>, RecordReadFailure> {
        let reader = match &mut self.reader {
            Some(reader) => reader,
            none => {
                let file =
                    self.context.run_dir.open(RECORD).map_err(|error| {
                        RecordReadFailure::Io(ral_core::io::failure(&error.into()))
                    })?;
                none.insert(LocusReader::new(file))
            }
        };
        at.iter().map(|locus| reader.record(agent, locus)).collect()
    }

    fn refusal(&self, turn: &Turn, cause: RecordReadFailure) -> ContextFailure {
        let path = self.context.run_dir.path().join(RECORD);
        ContextFailure::ReadBack {
            turn: turn.id.into(),
            source: turn.agent.get().into(),
            record: ral_core::text::quote_native(path.as_os_str()),
            cause,
        }
    }
}

impl Context {
    fn log(&self) -> Log<'_> {
        Log {
            context: self,
            reader: None,
        }
    }

    /// The outermost gists and turns, each weighed by `tokens`.
    pub(crate) fn listed(&self, tokens: impl Fn(usize) -> u64) -> Vec<Entry> {
        self.tree
            .outermost()
            .map(|node| self.entry(node, &tokens))
            .collect()
    }

    /// What the gist over exactly `of` stands for.
    ///
    /// # Errors
    /// Refuses an end that is no turn, and a stretch with no gist.
    pub(crate) fn opened(
        &self,
        of: Span,
        tokens: impl Fn(usize) -> u64,
    ) -> Result<Vec<Entry>, ContextFailure> {
        self.ends(of)?;
        let under = self.tree.opened(of);
        let under = under.ok_or_else(|| ContextFailure::NoGist(of.into()))?;
        Ok(under.map(|node| self.entry(node, &tokens)).collect())
    }

    fn entry(&self, node: Node<'_>, tokens: impl Fn(usize) -> u64) -> Entry {
        let (kind, text) = match node {
            Node::Turn(turn) => (turn.kind.into(), opening_line(&turn.opening)),
            Node::Gist(_, gist) => (self.gist_kind(gist), gist.words().text.clone()),
        };
        Entry {
            span: node.span(),
            kind,
            tokens: UnsignedInt(tokens(node.bytes())),
            text,
        }
    }

    fn gist_kind(&self, gist: &Gist) -> NodeKind {
        if self.tree.waits(gist) {
            NodeKind::Waits
        } else {
            NodeKind::Gist
        }
    }

    /// The turns of `of` as they were.
    ///
    /// # Errors
    /// Refuses an end that is no turn, a stretch holding the turn being written
    /// or more than [`READ_TURNS`], and a turn whose file will not read back.
    pub(crate) fn read_transcript(&self, of: Span) -> Result<Vec<TranscriptTurn>, ContextFailure> {
        self.closed(of)?;
        let turns = self.tree.within(of).count();
        if turns > READ_TURNS {
            return Err(ContextFailure::ReadTooWide {
                turns: turns.into(),
                limit: READ_TURNS.into(),
            });
        }
        let mut log = self.log();
        self.tree
            .within(of)
            .map(|turn| {
                Ok(TranscriptTurn {
                    turn: UnsignedInt(turn.id),
                    kind: turn.kind.into(),
                    messages: log.messages(turn)?.iter().map(transcript_message).collect(),
                })
            })
            .collect()
    }

    fn ends(&self, of: Span) -> Result<(), ContextFailure> {
        match [of.from(), of.to()]
            .into_iter()
            .find(|&id| self.tree.find(id).is_none())
        {
            Some(id) => Err(ContextFailure::NoTurn(id.into())),
            None => Ok(()),
        }
    }

    /// The ends of `of` are turns, and none within it is being written.
    fn closed(&self, of: Span) -> Result<(), ContextFailure> {
        self.ends(of)?;
        match self.unclosed_turn().filter(|&id| of.contains(id)) {
            Some(id) => Err(ContextFailure::CurrentlyWritten(id.into())),
            None => Ok(()),
        }
    }

    /// Every matching line of the turns and gists of `over` — or of all of
    /// them, but the turn being written — the newest first, a gist before its
    /// last turn.
    ///
    /// # Errors
    /// Refuses a stretch [`Self::read_transcript`] refuses for its ends, and a
    /// turn whose file will not read back.
    pub(crate) fn grep_transcript(
        &self,
        pattern: &Regex,
        over: Option<Span>,
    ) -> Result<Found, ContextFailure> {
        if let Some(of) = over {
            self.closed(of)?;
        }
        let unclosed = self.unclosed_turn();
        let turns = self
            .tree
            .turns()
            .filter(|turn| Some(turn.id) != unclosed)
            .map(Node::Turn);
        let gists = self.tree.gists().map(|(span, gist)| Node::Gist(span, gist));
        // Stable, so a gist stays ahead of the lone turn it covers.
        let mut nodes: Vec<_> = gists
            .chain(turns)
            .filter(|node| over.is_none_or(|of| node.span().within(of)))
            .collect();
        nodes.sort_by_key(|node| (Reverse(node.span().to()), node.span().from()));
        let mut log = self.log();
        let mut found = Found::default();
        for node in nodes {
            let (kind, under, texts) = match node {
                Node::Turn(turn) => {
                    let messages = log.messages(turn)?;
                    let under = self.tree.over(turn.id).map(|(span, _)| span);
                    let texts = messages.iter().map(searched_text).collect();
                    (turn.kind.into(), under, texts)
                }
                Node::Gist(span, gist) => (
                    self.gist_kind(gist),
                    self.tree.above(span),
                    vec![gist.words().text.clone()],
                ),
            };
            for text in &texts {
                for (index, line) in text.lines().enumerate() {
                    if pattern.is_match(line) {
                        found.total.0 += 1;
                        if found.hits.len() < GREP_HITS {
                            found.hits.push(Hit {
                                span: node.span(),
                                kind,
                                under,
                                line: UnsignedInt(index + 1),
                                text: line[..line.floor_char_boundary(GREP_TEXT_BYTES)].into(),
                            });
                        }
                    }
                }
            }
        }
        Ok(found)
    }
}

/// What a message contributes to a search — read off the same narrowing a
/// read answers with, so nothing is searchable that is not readable.
/// A binary payload and a provider extension carry no text a pattern could
/// mean, and contribute none.
fn searched_text(message: &ChatMessage) -> String {
    transcript_message(message)
        .parts
        .into_iter()
        .filter_map(|part| match part {
            TranscriptPart::Text { content: text }
            | TranscriptPart::Result { content: text }
            | TranscriptPart::Reasoning { content: text }
            | TranscriptPart::Program { source: text, .. } => Some(text),
            TranscriptPart::Binary { .. } | TranscriptPart::Custom { .. } => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A [`ChatMessage`] as material: role kept verbatim, content narrowed to
/// [`TranscriptPart`]s so a reader never meets a serialization of a Rust
/// struct standing in for content.
fn transcript_message(message: &ChatMessage) -> TranscriptMessage {
    TranscriptMessage {
        role: (&message.role).into(),
        parts: message.content.iter().filter_map(transcript_part).collect(),
    }
}

/// One arm per [`ContentPart`] variant — exhaustive, so a variant genai adds
/// later is a compile error here rather than a silent blob dump.
fn transcript_part(part: &ContentPart) -> Option<TranscriptPart> {
    match part {
        ContentPart::Text(text) => Some(TranscriptPart::Text {
            content: text.clone(),
        }),
        ContentPart::ToolCall(call) => Some(transcript_program(call)),
        ContentPart::ToolResponse(response) => Some(TranscriptPart::Result {
            content: response.content.clone(),
        }),
        ContentPart::ReasoningContent(text) => Some(TranscriptPart::Reasoning {
            content: text.clone(),
        }),
        ContentPart::Binary(binary) => Some(transcript_binary(binary)),
        ContentPart::Custom(custom) => Some(transcript_custom(custom)),
        // An opaque provider continuation token, carrying no information of
        // its own — it produces no part.
        ContentPart::ThoughtSignature(_) => None,
    }
}

/// The tool call IS the ral program the agent ran, so for exarch's one tool
/// this carries the script source rather than the raw arguments JSON; any
/// other tool carries its name and argument keys instead of their values.
fn transcript_program(call: &ToolCall) -> TranscriptPart {
    let keys = call
        .fn_arguments
        .as_object()
        .map_or_default(|args| args.keys().cloned().collect());
    let source = if call.fn_name == RAL_TOOL {
        call.fn_arguments
            .get(COMMAND)
            .and_then(serde_json::Value::as_str)
            .map_or_default(str::to_string)
    } else {
        String::new()
    };
    TranscriptPart::Program {
        tool: call.fn_name.clone(),
        source,
        keys,
    }
}

fn transcript_binary(binary: &Binary) -> TranscriptPart {
    TranscriptPart::Binary {
        content_type: binary.content_type.clone(),
        name: binary.name.clone().unwrap_or_default(),
        bytes: UnsignedInt(binary_payload_bytes(&binary.source)),
    }
}

/// Exact for canonical padded base64, a floored estimate otherwise; not a validator.
/// A URL names no local bytes.
fn binary_payload_bytes(source: &BinarySource) -> usize {
    match source {
        BinarySource::Url(_) => 0,
        BinarySource::Base64(data) => {
            let padding = data.bytes().rev().take_while(|&c| c == b'=').count();
            ((data.len() / 4) * 3).saturating_sub(padding)
        }
    }
}

fn transcript_custom(custom: &CustomPart) -> TranscriptPart {
    let (provider, model) = custom
        .model_iden
        .as_ref()
        .map_or_default(|iden| (iden.adapter_kind.to_string(), iden.model_name.to_string()));
    TranscriptPart::Custom { provider, model }
}
