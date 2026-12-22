//! The transcript reader: locate the items a read or grep names under the
//! session lock, then read turns back through their [`Pointer`]s with the
//! lock gone — each record checked against its [`Locus`](crate::record::Locus) sum before it
//! is parsed.

use super::table::Item;
use super::{
    Body, Context, ItemKind, Pointer, Span, Turn, chat_messages, not_recorded_refusal_turn,
    resident_messages,
};
use crate::failure::{ContextFailure, RecordReadFailure};
use crate::provider::tools::{COMMAND, RAL_TOOL};
use crate::record::log::LocusReader;
use crate::record::{AgentId, RECORD, Recorded, Role, Transcript, TurnKind};
use genai::chat::{Binary, BinarySource, ChatMessage, ChatRole, ContentPart, CustomPart, ToolCall};
use ral_core::data::datum::UnsignedInt;
use ral_core::own::OwnDir;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn open_log(run_dir: &OwnDir) -> Result<LocusReader, RecordReadFailure> {
    run_dir
        .open(RECORD)
        .map(LocusReader::new)
        .map_err(|error| RecordReadFailure::Io(ral_core::io::failure(&error.into())))
}

fn record_name(run_dir: &OwnDir) -> PathBuf {
    run_dir.path().join(RECORD)
}

/// One line of one message that matched `` exarch-transcript `grep ``'s pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrepHit {
    /// The item the line lies in, by `(span, kind)` — the search walks item
    /// by item, so a hit names one outright.
    pub span: Span,
    pub kind: ItemKind,
    pub role: ChatRole,
    /// 1-based, within that message's searched text; a note is one line.
    pub line: usize,
    pub text: String,
}

/// `hits` is capped; `total` is the true count, so a model reading a large
/// one knows to narrow rather than to page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrepAnswer {
    pub hits: Vec<GrepHit>,
    pub total: usize,
}

/// `` exarch-transcript `read ``'s answer: one element per turn, in transcript
/// order, each naming whose turn it was.
#[derive(Clone, Debug)]
pub struct TranscriptTurn {
    pub turn: u64,
    pub role: Role,
    pub messages: Vec<TranscriptMessage>,
}

/// One [`genai::chat::ChatMessage`] as the model actually saw it, narrowed
/// to [`TranscriptPart`]s rather than the provider's raw content parts.
#[derive(Clone, Debug)]
pub struct TranscriptMessage {
    pub role: ChatRole,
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

/// Where one turn's records are: in hand, or at the address to read them
/// back by.
enum Source {
    Held(Vec<Transcript>),
    Located(Pointer),
}

/// One turn as a transcript read places it: whose it was, and where its records
/// lie.
struct Placed {
    id: u64,
    role: Role,
    source: Source,
}

impl Placed {
    /// The whole of "seek in the context, then the file": one turn's records
    /// where they are held, or the address to read them back by.
    fn of(turn: &Turn) -> Self {
        let source = match &turn.body {
            Body::Here {
                records,
                origin: None,
            } => Source::Held(
                records
                    .iter()
                    .map(|recorded| recorded.value().clone())
                    .collect(),
            ),
            Body::Here {
                origin: Some(at), ..
            }
            | Body::Evicted { at, .. }
            | Body::Withdrawn { at } => Source::Located(at.clone()),
        };
        Self {
            id: turn.id,
            role: turn.role,
            source,
        }
    }
}

/// What a search covers: a turn's material, or an eviction's note.
enum Searchable {
    Turn(TurnKind, Placed),
    Note(Span, String),
}

/// One turn's own material, wherever the lineage keeps it.
fn turn_messages(records: &[Transcript]) -> Vec<ChatMessage> {
    records.iter().flat_map(chat_messages).collect()
}

fn material(
    open: &mut Option<LocusReader>,
    run_dir: &OwnDir,
    turn: &Placed,
) -> Result<Vec<ChatMessage>, ContextFailure> {
    match &turn.source {
        Source::Held(records) => Ok(turn_messages(records)),
        Source::Located(pointer) => read_pointer(open, run_dir, pointer)
            .map(|records| resident_messages(&records))
            .map_err(|error| {
                read_back_refusal(turn.id, pointer.source, &record_name(run_dir), error)
            }),
    }
}

/// Where every turn a read names lies, owned outright: the read borrows
/// nothing from the structure, so the enquiries can drop the session lock before
/// it touches a file.
///
pub(crate) struct TranscriptRead {
    turns: Vec<Placed>,
    run_dir: OwnDir,
}

impl TranscriptRead {
    /// One [`TranscriptTurn`] per turn the read touched, narrowed to
    /// [`TranscriptPart`]s rather than the provider's own content parts.
    ///
    /// # Errors
    /// Refuses a turn whose file will not read back.
    pub(crate) fn turns(self) -> Result<Vec<TranscriptTurn>, ContextFailure> {
        let Self { turns, run_dir } = self;
        let mut open = None;
        turns
            .into_iter()
            .map(|turn| {
                Ok(TranscriptTurn {
                    turn: turn.id,
                    role: turn.role,
                    messages: material(&mut open, &run_dir, &turn)?
                        .iter()
                        .map(transcript_message)
                        .collect(),
                })
            })
            .collect()
    }
}

/// Where every item a search covers lies, in index order, owned outright as
/// [`TranscriptRead`] is.
pub(crate) struct TranscriptSearch {
    items: Vec<Searchable>,
    run_dir: OwnDir,
}

impl TranscriptSearch {
    /// One hit per matching line, in index order and bounded by
    /// [`GREP_HITS`]. Searched item by item, a note as the one line it is,
    /// so every hit names the item it lies in.
    ///
    /// # Errors
    /// Refuses any named evidence that will not read back.
    pub(crate) fn grep(self, pattern: &Regex) -> Result<GrepAnswer, ContextFailure> {
        let Self { items, run_dir } = self;
        let mut open = None;
        let mut tally = Tally::default();
        for item in items {
            let (span, kind, messages) = match item {
                Searchable::Note(span, note) => {
                    (span, ItemKind::Eviction, vec![ChatMessage::user(note)])
                }
                Searchable::Turn(kind, turn) => (
                    Span::single(turn.id),
                    ItemKind::Turn(kind),
                    material(&mut open, &run_dir, &turn)?,
                ),
            };
            grep_messages(pattern, span, kind, &messages, &mut tally);
        }
        Ok(tally.answer())
    }
}

fn read_pointer(
    open: &mut Option<LocusReader>,
    run_dir: &OwnDir,
    pointer: &Pointer,
) -> Result<Vec<Recorded<Transcript>>, RecordReadFailure> {
    if open.is_none() {
        *open = Some(open_log(run_dir)?);
    }
    let reader = open.as_mut().expect("the pass owns an open reader");
    pointer
        .loci
        .iter()
        .map(|locus| reader.record(pointer.source, locus))
        .collect()
}

impl Context {
    /// Read the turns named, in transcript order, as one [`TranscriptTurn`]
    /// each — addressed by its own `turn` field rather than by argument
    /// position.
    ///
    /// What comes back is each turn's own material, wherever the lineage
    /// keeps it: in the context, departed to this log's file, or first
    /// recorded in an ancestor's.
    ///
    /// Both halves in one call — [`Self::locate_read`] then
    /// [`TranscriptRead::turns`] — for a test; the enquiries keeps them apart so
    /// only the first runs under the session lock.
    ///
    /// # Errors
    /// Refuses a read that names no turn, a turn this lineage never recorded,
    /// the turn being written now, or one whose file will not read back.
    #[cfg(test)]
    pub(crate) fn read_transcript(
        &self,
        turns: &[u64],
    ) -> Result<Vec<TranscriptTurn>, ContextFailure> {
        self.locate_read(turns)?.turns()
    }

    /// `Self::read_transcript`'s first half: resolve every turn the read
    /// names under the caller's lock, borrowing nothing, so the read itself
    /// can run once that lock is gone.
    ///
    /// # Errors
    /// Refuses whatever `Self::read_transcript` refuses at location time.
    pub(crate) fn locate_read(&self, turns: &[u64]) -> Result<TranscriptRead, ContextFailure> {
        Ok(TranscriptRead {
            turns: self
                .readable(turns)?
                .into_iter()
                .filter_map(|id| self.turn(id).map(Placed::of))
                .collect(),
            run_dir: self.table.run_dir().clone(),
        })
    }

    /// The turns a read or a narrowed search names, in transcript order:
    /// deduplicated, each recorded, and none of them the one in hand.
    ///
    /// # Errors
    /// Refuses a read naming no turn, a turn never recorded, and the turn
    /// being written now.
    fn readable(&self, turns: &[u64]) -> Result<Vec<u64>, ContextFailure> {
        let named: BTreeSet<u64> = turns.iter().copied().collect();
        if named.is_empty() {
            return Err(ContextFailure::EmptySelection);
        }
        for &id in &named {
            if self.turn(id).is_none() {
                return Err(not_recorded_refusal_turn(id, self.reach()));
            }
            if self.unclosed_turn() == Some(id) {
                return Err(ContextFailure::CurrentlyWritten(id.into()));
            }
        }
        Ok(named.into_iter().collect())
    }

    /// Search closed turns and eviction notes; refuse unreadable evidence.
    ///
    /// Both halves in one call — [`Self::locate_grep`] then
    /// [`TranscriptSearch::grep`] — for a test; the enquiries keeps them apart so
    /// only the first runs under the session lock.
    ///
    /// # Errors
    /// Refuses a narrowing `Self::read_transcript` refuses.
    #[cfg(test)]
    pub(crate) fn grep_transcript(
        &self,
        pattern: &Regex,
        turns: Option<&[u64]>,
    ) -> Result<GrepAnswer, ContextFailure> {
        self.locate_grep(turns)?.grep(pattern)
    }

    /// `Self::grep_transcript`'s first half: where every searchable item
    /// lies, resolved under the caller's lock and borrowing nothing.
    ///
    /// With no narrowing at all, every turn bar the one in hand and every
    /// noted eviction; with one, the turns named and every noted eviction all
    /// of whose turns are named. A forced eviction's eviction has no note to search.
    ///
    /// # Errors
    /// Refuses whatever `Self::grep_transcript` refuses at location time.
    pub(crate) fn locate_grep(
        &self,
        turns: Option<&[u64]>,
    ) -> Result<TranscriptSearch, ContextFailure> {
        let named = turns
            .map(|narrowing| self.readable(narrowing))
            .transpose()?;
        let unclosed = self.unclosed_turn();
        let searched = |id: u64| match &named {
            Some(named) => named.binary_search(&id).is_ok(),
            None => Some(id) != unclosed,
        };
        let items = self
            .table
            .items()
            .into_iter()
            .filter_map(|item| match item {
                Item::Turn(turn) => {
                    searched(turn.id).then(|| Searchable::Turn(turn.kind, Placed::of(turn)))
                }
                Item::Eviction((eviction, _)) => eviction
                    .note
                    .clone()
                    .filter(|_| {
                        self.table
                            .turns()
                            .iter()
                            .filter(|turn| eviction.span.contains(turn.id))
                            .all(|turn| searched(turn.id))
                    })
                    .map(|note| Searchable::Note(eviction.span, note)),
            })
            .collect();
        Ok(TranscriptSearch {
            items,
            run_dir: self.table.run_dir().clone(),
        })
    }
}

/// Hits one `` `grep `` answers with; `total` still counts them all.
const GREP_HITS: usize = 100;

/// What a hit's line is clipped to, in bytes.
const GREP_TEXT_BYTES: usize = 200;

/// The first [`GREP_HITS`] matches, and how many there were in all —
/// bounded, so a pattern that matches everything costs one answer rather
/// than the whole transcript. Hits are offered in index order (item, then
/// message, then line), so the first kept are the first in that order.
#[derive(Default)]
struct Tally {
    hits: Vec<GrepHit>,
    total: usize,
}

impl Tally {
    fn offer(&mut self, hit: GrepHit) {
        self.total += 1;
        if self.hits.len() < GREP_HITS {
            self.hits.push(hit);
        }
    }

    fn answer(self) -> GrepAnswer {
        GrepAnswer {
            hits: self.hits,
            total: self.total,
        }
    }
}

/// One hit per matching line of one item's messages.
fn grep_messages(
    pattern: &Regex,
    span: Span,
    kind: ItemKind,
    messages: &[ChatMessage],
    tally: &mut Tally,
) {
    for message in messages {
        for (index, line) in searched_text(message).lines().enumerate() {
            if pattern.is_match(line) {
                tally.offer(GrepHit {
                    span,
                    kind,
                    role: message.role.clone(),
                    line: index + 1,
                    text: line[..line.floor_char_boundary(GREP_TEXT_BYTES)].to_string(),
                });
            }
        }
    }
}

/// What a message contributes to a search — read off the same narrowing a
/// `` `read `` answers with, so nothing is searchable that is not readable.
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
        role: message.role.clone(),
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

fn read_back_refusal(
    turn: u64,
    source: AgentId,
    path: &std::path::Path,
    cause: RecordReadFailure,
) -> ContextFailure {
    ContextFailure::ReadBack {
        turn: turn.into(),
        source: source.get().into(),
        record: ral_core::text::quote_native(path.as_os_str()),
        cause,
    }
}
