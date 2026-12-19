//! The transcript reader: locate the items a read or grep names under the
//! session lock, then read turns back through their [`Pointer`]s with the
//! lock gone — each record checked against its [`Locus`] sum before it
//! is parsed.

use super::state::admissible_prefix;
use super::table::Item;
use super::{
    Body, Context, ItemKind, Linked, Location, Pointer, Span, Turn, chat_messages,
    not_recorded_refusal_turn, resident_messages, turn_identity,
};
use crate::failure::{ContextFailure, RecordReadFailure};
use crate::provider::tools::{COMMAND, RAL_TOOL};
use crate::record::log::LocusReader;
use crate::record::{
    AgentId, GrepAnswer, GrepHit, Locus, RECORD, Record, Recorded, Role, Transcript,
    TranscriptMessage, TranscriptPart, TranscriptTurn, TurnKind,
};
use genai::chat::{Binary, BinarySource, ChatMessage, ContentPart, CustomPart, ToolCall};
use ral_core::own::OwnDir;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// One reader of session `source`'s record log under `sessions`: the model
/// fold's one open of it.
fn open_log(sessions: &OwnDir, source: AgentId) -> Result<LocusReader, RecordReadFailure> {
    sessions
        .dir(&source.to_string())
        .and_then(|dir| dir.open(RECORD))
        .map(LocusReader::new)
        .map_err(|error| RecordReadFailure::Io(ral_core::io::failure(&error.into())))
}

/// Session `source`'s record log, as messages name it.
fn record_name(sessions: &OwnDir, source: AgentId) -> PathBuf {
    sessions.path().join(source.to_string()).join(RECORD)
}

fn read_at(
    reader: &mut LocusReader,
    locus: &Locus,
) -> Result<Recorded<Transcript>, RecordReadFailure> {
    let record = reader.record(locus)?;
    match record.value() {
        Record::Transcript(p) => Ok(record.with_value(p.clone())),
        Record::Control(_) | Record::Display(_) | Record::Forensic(_) => {
            Err(RecordReadFailure::NonTranscriptRecord)
        }
    }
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

/// A placed turn's material, read back through `open` from `sessions`:
/// consecutive turns naming one log share the one reader, so each file is
/// read in a single pass in locus order.
///
/// # Errors
/// Names the turn and the file that will not read back.
fn material(
    open: &mut Option<(AgentId, LocusReader)>,
    sessions: &OwnDir,
    turn: &Placed,
) -> Result<Vec<ChatMessage>, ContextFailure> {
    match &turn.source {
        Source::Held(records) => Ok(turn_messages(records)),
        Source::Located(Pointer { source, loci }) => read_pointer(open, sessions, *source, loci)
            .map(|records| resident_messages(&records))
            .map_err(|error| {
                read_back_refusal(turn.id, *source, &record_name(sessions, *source), error)
            }),
    }
}

/// What a search does where a turn's file will not read back: refuse by
/// path, or pass over the turn. A narrowing answers for what it named; a
/// search of the whole transcript passes over what it cannot reach.
#[derive(Clone, Copy)]
enum Unreadable {
    Skip,
    Refuse,
}

/// Where every turn a read names lies, owned outright: the read borrows
/// nothing from the structure, so the enquiries can drop the session lock before
/// it touches a file.
///
/// A fork can leave consecutive turns in two files, so placement is per turn.
pub(crate) struct TranscriptRead {
    turns: Vec<Placed>,
    sessions: OwnDir,
}

impl TranscriptRead {
    /// One [`TranscriptTurn`] per turn the read touched, narrowed to
    /// [`TranscriptPart`]s rather than the provider's own content parts.
    ///
    /// # Errors
    /// Refuses a turn whose file will not read back.
    pub(crate) fn turns(self) -> Result<Vec<TranscriptTurn>, ContextFailure> {
        let Self { turns, sessions } = self;
        let mut open = None;
        turns
            .into_iter()
            .map(|turn| {
                Ok(TranscriptTurn {
                    turn: turn.id,
                    role: turn.role,
                    messages: material(&mut open, &sessions, &turn)?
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
    unreadable: Unreadable,
    sessions: OwnDir,
}

impl TranscriptSearch {
    /// One hit per matching line, in index order and bounded by
    /// [`GREP_HITS`]. Searched item by item, a note as the one line it is,
    /// so every hit names the item it lies in.
    ///
    /// # Errors
    /// Refuses a file that will not read back, where a narrowing named it.
    pub(crate) fn grep(self, pattern: &Regex) -> Result<GrepAnswer, ContextFailure> {
        let Self {
            items,
            unreadable,
            sessions,
        } = self;
        let mut open = None;
        let mut tally = Tally::default();
        for item in items {
            let (span, kind, messages) = match item {
                Searchable::Note(span, note) => {
                    (span, ItemKind::Eviction, vec![ChatMessage::user(note)])
                }
                Searchable::Turn(kind, turn) => match material(&mut open, &sessions, &turn) {
                    Ok(messages) => (Span::single(turn.id), ItemKind::Turn(kind), messages),
                    Err(refusal) => match unreadable {
                        Unreadable::Refuse => return Err(refusal),
                        Unreadable::Skip => continue,
                    },
                },
            };
            grep_messages(pattern, span, kind, &messages, &mut tally);
        }
        Ok(tally.answer())
    }
}

/// Read one turn's records off session `source`'s log under `sessions`,
/// reusing the reader already open when consecutive turns name one
/// session — so a lineage of many files costs one descriptor, never two.
fn read_pointer(
    open: &mut Option<(AgentId, LocusReader)>,
    sessions: &OwnDir,
    source: AgentId,
    loci: &[Locus],
) -> Result<Vec<Recorded<Transcript>>, RecordReadFailure> {
    if open.as_ref().is_none_or(|(id, _)| *id != source) {
        // Closed before the next is opened.
        drop(open.take());
        *open = Some((source, open_log(sessions, source)?));
    }
    let (_, reader) = open.as_mut().expect("just opened, or already open");
    loci.iter().map(|locus| read_at(reader, locus)).collect()
}

/// Validate each resident turn before cutting it to the prefix that owes no results.
pub(super) fn read_seeds(
    sessions: &OwnDir,
    turns: &[Linked],
) -> Result<Vec<Vec<Recorded<Transcript>>>, ContextFailure> {
    let mut open = None;
    turns
        .iter()
        .filter(|linked| linked.row.location == Location::Resident)
        .map(|Linked { row, at }| {
            let mut records =
                read_pointer(&mut open, sessions, at.source, &at.loci).map_err(|cause| {
                    read_back_refusal(row.id, at.source, &record_name(sessions, at.source), cause)
                })?;
            let record =
                || ral_core::text::quote_native(record_name(sessions, at.source).as_os_str());
            let (id, role) = records
                .first()
                .and_then(|first| turn_identity(first.value()))
                .ok_or_else(|| ContextFailure::MissingInheritedOpener {
                    turn: row.id.into(),
                    source: at.source.get().into(),
                    record: record(),
                })?;
            if (id, role) != (row.id, row.role) {
                return Err(ContextFailure::MismatchedInheritedOpener {
                    turn: row.id.into(),
                    source: at.source.get().into(),
                    record: record(),
                    expected_role: row.role.as_str().into(),
                    found_turn: id.into(),
                    found_role: role.as_str().into(),
                });
            }
            let end = admissible_prefix(&records).map_err(|recorded| {
                let seq = recorded.locus().seq();
                ContextFailure::InadmissibleInheritedRecord {
                    turn: row.id.into(),
                    source: at.source.get().into(),
                    record: record(),
                    commit: seq.commit().into(),
                    index: seq.index().into(),
                }
            })?;
            records.truncate(end);
            Ok(records)
        })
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
            sessions: self.table.sessions().clone(),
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

    /// Search the closed turns' text and the evictions' notes: the ones a
    /// narrowing names, or the whole transcript. Each file is read in one
    /// pass in locus order, and every hit names the item it lies in.
    ///
    /// An unreadable turn is refused when a narrowing named it and passed
    /// over when the whole transcript was searched.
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
        let (named, unreadable) = match turns {
            None => (None, Unreadable::Skip),
            Some([]) => {
                return Err(ContextFailure::EmptySelection);
            }
            Some(narrowing) => (
                Some(
                    self.readable(narrowing)?
                        .into_iter()
                        .collect::<BTreeSet<u64>>(),
                ),
                Unreadable::Refuse,
            ),
        };
        let unclosed = self.unclosed_turn();
        let searched = |id: u64| match &named {
            Some(named) => named.contains(&id),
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
            unreadable,
            sessions: self.table.sessions().clone(),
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
            TranscriptPart::Text(text)
            | TranscriptPart::Result(text)
            | TranscriptPart::Reasoning(text)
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
        ContentPart::Text(text) => Some(TranscriptPart::Text(text.clone())),
        ContentPart::ToolCall(call) => Some(transcript_program(call)),
        ContentPart::ToolResponse(response) => {
            Some(TranscriptPart::Result(response.content.clone()))
        }
        ContentPart::ReasoningContent(text) => Some(TranscriptPart::Reasoning(text.clone())),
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
        bytes: binary_payload_bytes(&binary.source),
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
