//! Physical lines, and the run log as a value.

use super::context::Context;
use super::decision::Pre;
use super::{
    AgentId, Cause, Commit, ControlState, Cursor, Forest, Line, Locus, Node, NonEmpty, RECORD,
    Record, Recorded, Refusal, Seq, Sum, Transcript,
};
use crate::failure::{RecordLineFailure, RecordReadFailure, RecordingFailure, RecordingStage};
use ral_core::fact::{DecodeFailure, JsonEncodeFailure, JsonSyntaxFailure};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod raw;
#[cfg(test)]
use raw::seal;
use raw::{enclose, encode, unseal};

#[derive(Debug)]
enum Unsealed {
    Syntax(JsonSyntaxFailure),
    Shape(DecodeFailure),
    Sum { sealed: String, actual: Sum },
    Records(DecodeFailure),
}

impl Unsealed {
    fn is_tear(&self) -> bool {
        matches!(self, Self::Syntax(_) | Self::Sum { .. })
    }
}

impl From<Unsealed> for RecordLineFailure {
    fn from(value: Unsealed) -> Self {
        match value {
            Unsealed::Syntax(cause) => Self::JsonSyntax(cause),
            Unsealed::Shape(cause) => Self::InvalidEnvelope(cause),
            Unsealed::Sum { sealed, actual } => Self::SealMismatch {
                sealed,
                actual: actual.to_string(),
            },
            Unsealed::Records(cause) => Self::InvalidRecords(cause),
        }
    }
}

/// A complete, sealed physical line. Projection never remints a locus.
#[derive(Debug, Clone)]
pub(in crate::record) struct PhysicalLine {
    number: u64,
    bytes: Range<u64>,
    sum: Sum,
    at_unix_ms: u64,
    line: Line,
}

impl PhysicalLine {
    fn parse(number: u64, bytes: Range<u64>, text: &[u8]) -> Result<Self, Unsealed> {
        Self::decode(&unseal(text)?, number, bytes)
    }

    fn decode(
        sealed: &raw::SealedLine<'_>,
        number: u64,
        bytes: Range<u64>,
    ) -> Result<Self, Unsealed> {
        let (at_unix_ms, line) = super::json::RawBody::read(sealed.body())
            .and_then(|body| body.validate())
            .map_err(Unsealed::Records)?;
        Ok(Self {
            number,
            bytes,
            sum: sealed.sum,
            at_unix_ms,
            line,
        })
    }

    pub(in crate::record) fn cursor(&self) -> Cursor {
        Cursor {
            commit: self.number,
            end: self.bytes.end,
        }
    }

    pub(in crate::record) fn bytes(&self) -> Range<u64> {
        self.bytes.clone()
    }

    pub(in crate::record) fn at_unix_ms(&self) -> u64 {
        self.at_unix_ms
    }

    pub(in crate::record) fn line(&self) -> &Line {
        &self.line
    }

    /// The line's rows, each at its slot.
    pub(in crate::record) fn records(&self) -> Vec<Recorded<Record>> {
        self.line
            .project()
            .into_iter()
            .enumerate()
            .map(|(slot, (agent, record))| {
                let locus = Locus {
                    seq: Seq::new(self.number, slot),
                    bytes: self.bytes(),
                    sum: self.sum,
                };
                Recorded::new(agent, locus, self.at_unix_ms, record)
            })
            .collect()
    }

    /// `agent`'s slice, after its previous one at line `prev`.
    pub(in crate::record) fn slice_for(&self, agent: AgentId, prev: u64) -> Option<Commit> {
        NonEmpty::collect(
            self.records()
                .into_iter()
                .filter(|record| record.agent() == agent),
        )
        .map(|records| Commit { prev, records })
    }
}

/// `records` cut into one slice per agent, in order of first appearance.
fn slices(records: Vec<Recorded<Record>>, forest: &Forest) -> Vec<Commit> {
    let mut slots = BTreeMap::new();
    let mut slices: Vec<Commit> = Vec::new();
    for record in records {
        let agent = record.agent();
        if let Some(&slot) = slots.get(&agent) {
            let slice: &mut Commit = &mut slices[slot];
            slice.records.rest.push(record);
        } else {
            let _ = slots.insert(agent, slices.len());
            slices.push(Commit {
                prev: forest.get(agent).map_or(0, |node| node.last_slice),
                records: NonEmpty::one(record),
            });
        }
    }
    slices
}

/// The transcript rows of an existing agent are admitted by its context.
fn admit_transcripts(
    rows: &[Recorded<Transcript>],
    context: Option<&Context>,
) -> Result<(), Refusal> {
    let Some(first) = rows.first() else {
        return Ok(());
    };
    match context {
        Some(context) if context.agent() == first.agent() => {
            context.validate_transcripts(rows.iter().cloned())
        }
        Some(_) | None => Err(Refusal::at(
            first.locus().seq(),
            format!(
                "agent {}: this line writes its transcript, so its context must be given",
                first.agent()
            ),
        )),
    }
}

/// Refusal of a bounded physical read. Only the caller can allow a final tear.
#[derive(Debug)]
pub(super) struct LineError {
    pub(super) bytes: Range<u64>,
    tear: bool,
    error: io::Error,
}

impl LineError {
    pub(super) fn is_tear(&self) -> bool {
        self.tear
    }
}

impl From<LineError> for io::Error {
    fn from(value: LineError) -> Self {
        value.error
    }
}

pub(super) fn read_lines<R: Read + Seek>(
    mut source: R,
    path: &Path,
    from: Cursor,
    end: u64,
) -> io::Result<impl Iterator<Item = Result<PhysicalLine, LineError>> + use<R>> {
    let path = ral_core::path::shown(path);
    let len = end.checked_sub(from.end).ok_or_else(|| {
        io::Error::other(format!(
            "cannot read {path}: byte {} is beyond the sampled end {end}",
            from.end,
        ))
    })?;
    let _ = source.seek(SeekFrom::Start(from.end))?;
    let mut reader = BufReader::new(source.take(len));
    let mut bytes = Vec::new();
    let mut cursor = from;
    Ok(std::iter::from_fn(move || {
        if cursor.end == end {
            return None;
        }
        let start = cursor.end;
        let mut tear = false;
        let result = (|| {
            let number = cursor
                .commit
                .checked_add(1)
                .ok_or_else(|| io::Error::other("run line number overflow"))?;
            bytes.clear();
            let count = reader.read_until(b'\n', &mut bytes)?;
            cursor.end += count as u64;
            if let Some(text) = bytes.strip_suffix(b"\n") {
                cursor.commit = number;
                PhysicalLine::parse(number, start..cursor.end, text).map_err(|fault| {
                    tear = fault.is_tear();
                    let cause = RecordLineFailure::from(fault);
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("line {number} of {path} {}", cause.describe()),
                    )
                })
            } else {
                tear = cursor.end == end;
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "{path}: line {number} at byte {start} has no terminating newline (read through byte {}, expected bound {end})",
                        cursor.end,
                    ),
                ))
            }
        })();
        Some(result.map_err(|error| {
            let bytes = start..cursor.end;
            cursor.end = end;
            LineError { bytes, tear, error }
        }))
    }))
}

#[cfg(test)]
pub(crate) fn commit_line(line: &Line) -> Vec<u8> {
    seal(0, line).expect("a line serialises").1
}

#[cfg(test)]
pub(crate) fn parse_line(bytes: &[u8]) -> Option<(Sum, Line)> {
    let line = PhysicalLine::parse(1, 0..bytes.len() as u64, bytes).ok()?;
    Some((line.sum, line.line))
}

#[derive(Clone, Debug)]
pub enum Unavailable {
    Failed(Arc<Failure>),
    Ended,
}

#[derive(Debug)]
pub struct Failure {
    cause: Cause,
    kind: io::ErrorKind,
}

impl Failure {
    pub(crate) fn new(cause: Cause, kind: io::ErrorKind) -> Self {
        Self { cause, kind }
    }

    /// The writer of the run in `dir` failed at `stage`.
    pub(crate) fn recording(
        dir: Option<&OwnDir>,
        stage: RecordingStage,
        error: &io::Error,
    ) -> Self {
        Self::new(
            Cause::Recording(RecordingFailure::Recording {
                record: dir.map(|dir| ral_core::path::shown(dir.path().join(RECORD))),
                stage,
                cause: ral_core::io::failure(error),
            }),
            error.kind(),
        )
    }

    pub fn cause(&self) -> &Cause {
        &self.cause
    }

    pub fn failure(&self) -> RecordingFailure {
        if let Cause::Recording(failure) = &self.cause {
            failure.clone()
        } else {
            RecordingFailure::Ended
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.cause.explain())
    }
}

impl Unavailable {
    pub fn failure(&self) -> RecordingFailure {
        match self {
            Self::Failed(failure) => failure.failure(),
            Self::Ended => RecordingFailure::Ended,
        }
    }

    pub fn kind(&self) -> io::ErrorKind {
        match self {
            Self::Failed(failure) => failure.kind,
            Self::Ended => io::ErrorKind::BrokenPipe,
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let failure = self.failure();
        f.write_str(&failure.describe())?;
        for hint in failure.advice() {
            write!(f, "; {hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Unavailable {}

impl From<Unavailable> for io::Error {
    fn from(failure: Unavailable) -> Self {
        Self::new(failure.kind(), failure)
    }
}

/// One step of a bounded read: the cursor past a line, and the agent's slice of
/// it, if any.
pub(crate) type ReadStep = io::Result<(Cursor, Option<Commit>)>;

type Lines = Box<dyn Iterator<Item = Result<PhysicalLine, LineError>> + Send>;

/// The folds of every accepted line.
struct Ledger {
    written: Cursor,
    forest: Forest,
}

enum Storage {
    /// The founding line publishes the file.
    Unpublished,
    File(Arc<File>),
    #[cfg(test)]
    Fileless(Vec<u8>),
}

/// The single writer of a run.
pub(crate) struct Log {
    ledger: Ledger,
    /// Absent only for a log kept in memory.
    dir: Option<OwnDir>,
    storage: Storage,
    /// A write failed, so the file may end in a partial line.
    broken: bool,
    #[cfg(test)]
    fail_after: Option<usize>,
}

/// One accepted and written line.
pub(crate) struct Appended {
    pub(crate) number: u64,
    /// One slice per agent the line shows rows to, in the order it first does.
    pub(crate) commits: Vec<Commit>,
    /// The opened state of the agent born on the line.
    pub(crate) born: Option<ControlState>,
}

#[derive(Debug)]
pub(crate) enum AppendError {
    /// Nothing was written.
    Refused(Refusal),
    /// The file may hold a partial line; every later append is `Broken`.
    Failed(io::Error),
    Broken,
}

impl From<Refusal> for AppendError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl Log {
    fn new(dir: Option<OwnDir>, storage: Storage, written: Cursor, forest: Forest) -> Self {
        Self {
            ledger: Ledger { written, forest },
            dir,
            storage,
            broken: false,
            #[cfg(test)]
            fail_after: None,
        }
    }

    pub(crate) fn founding(dir: &OwnDir) -> Self {
        Self::new(
            Some(dir.clone()),
            Storage::Unpublished,
            Cursor::start(),
            Forest::default(),
        )
    }

    /// Continue the run in `file`, whose accepted prefix ends at `written`.
    pub(crate) fn reopen(
        dir: &OwnDir,
        mut file: File,
        written: Cursor,
        forest: Forest,
    ) -> io::Result<Self> {
        let _ = file.seek(SeekFrom::Start(written.end))?;
        let storage = Storage::File(Arc::new(file));
        Ok(Self::new(Some(dir.clone()), storage, written, forest))
    }

    #[cfg(test)]
    pub(crate) fn fileless() -> Self {
        Self::new(
            None,
            Storage::Fileless(Vec::new()),
            Cursor::start(),
            Forest::default(),
        )
    }

    /// The state the next line is applied to. `held` are the folds of the
    /// agents it may touch, `context` the transcript it may read.
    pub(crate) fn pre<'a>(
        &'a self,
        at: u64,
        held: &'a [(AgentId, &mut ControlState)],
        context: Option<&'a Context>,
    ) -> Pre<'a> {
        Pre {
            number: self.ledger.written.commit.saturating_add(1),
            stamp: at,
            forest: &self.ledger.forest,
            states: held.iter().map(|(id, state)| (*id, &**state)).collect(),
            context,
        }
    }

    /// Apply, seal, check and write `line`, then step the `held` folds and
    /// `context`, which admits the line's transcript rows. A refusal changes
    /// nothing.
    ///
    /// The founding line publishes the file, so it is durable on return.
    pub(crate) fn append(
        &mut self,
        line: Line,
        held: &mut [(AgentId, &mut ControlState)],
        context: Option<&mut Context>,
        at: u64,
    ) -> Result<Appended, AppendError> {
        if self.broken {
            return Err(AppendError::Broken);
        }
        self.try_append(line, held, context, at)
            .inspect_err(|error| self.broken = matches!(error, AppendError::Failed(_)))
    }

    fn try_append(
        &mut self,
        line: Line,
        held: &mut [(AgentId, &mut ControlState)],
        context: Option<&mut Context>,
        at: u64,
    ) -> Result<Appended, AppendError> {
        let failed = |why: &str| AppendError::Failed(io::Error::other(why.to_owned()));
        let number = self
            .ledger
            .written
            .commit
            .checked_add(1)
            .ok_or_else(|| failed("run line number overflow"))?;
        let mut stepped = line.apply(&self.pre(at, held, context.as_deref()))?;
        let body =
            encode(at, &line).map_err(|error| AppendError::Failed(io::Error::other(error)))?;
        let (sum, mut bytes) = enclose(&body);
        bytes.push(b'\n');
        let start = self.ledger.written.end;
        let end = start
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| failed("run log byte offset overflow"))?;
        let line = PhysicalLine {
            number,
            bytes: start..end,
            sum,
            at_unix_ms: at,
            line,
        };
        let records = line.records();
        let newborn = line.line.newborn();
        let transcripts: Vec<_> = records
            .iter()
            .filter(|record| Some(record.agent()) != newborn)
            .filter_map(|record| match record.value() {
                Record::Transcript(row) => Some(record.with_value(row.clone())),
                Record::Control(_) | Record::Display(_) | Record::Forensic(_) => None,
            })
            .collect();
        admit_transcripts(&transcripts, context.as_deref())?;
        self.store(&bytes).map_err(AppendError::Failed)?;
        if let Some(context) = context {
            for row in transcripts {
                context
                    .step_transcript(row, None)
                    .expect("the context admitted its rows");
            }
        }
        self.ledger.written = line.cursor();
        let commits = slices(records, &self.ledger.forest);
        self.ledger.forest.install(stepped.delta);
        let born = newborn.and_then(|id| stepped.touched.remove(&id));
        for (agent, state) in held {
            if let Some(next) = stepped.touched.remove(agent) {
                **state = next;
            }
        }
        Ok(Appended {
            number,
            commits,
            born,
        })
    }

    /// Put a sealed line where the run keeps its lines.
    fn store(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        let partial = self.fail_after.as_mut().map_or(bytes.len(), |remaining| {
            let limit = bytes.len().min(*remaining);
            *remaining -= limit;
            limit
        });
        #[cfg(not(test))]
        let partial = bytes.len();
        match &mut self.storage {
            Storage::Unpublished => {
                let dir = self.dir.as_ref().expect("a founding log has a directory");
                #[cfg(not(any(test, feature = "test-util")))]
                let publication = dir.publish(RECORD, bytes, Visibility::Private);
                #[cfg(any(test, feature = "test-util"))]
                let publication = ral_core::own::on_publish(
                    || crate::crash::hit(crate::crash::Point::FoundStaged),
                    || crate::crash::hit(crate::crash::Point::FoundPublished),
                    || dir.publish(RECORD, bytes, Visibility::Private),
                );
                self.storage = Storage::File(Arc::new(publication?));
                Ok(())
            }
            Storage::File(file) => {
                let mut writer = &**file;
                writer.write_all(&bytes[..partial])?;
                if partial == bytes.len() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::StorageFull,
                        "injected record write failure",
                    ))
                }
            }
            #[cfg(test)]
            Storage::Fileless(image) => {
                image.extend_from_slice(bytes);
                Ok(())
            }
        }
    }

    /// A fresh agent ID.
    pub(crate) fn allocate(&mut self) -> Result<AgentId, Refusal> {
        let number = self.ledger.written.commit.saturating_add(1);
        self.ledger
            .forest
            .allocate()
            .ok_or_else(|| Refusal::at(Seq::new(number, 0), "run agent ID space exhausted"))
    }

    pub(crate) fn written(&self) -> Cursor {
        self.ledger.written
    }

    pub(crate) fn node(&self, agent: AgentId) -> Option<&Node> {
        self.ledger.forest.get(agent)
    }

    /// `agent` and its open descendants.
    pub(crate) fn subtree(&self, agent: AgentId) -> Vec<AgentId> {
        self.ledger.forest.subtree(agent)
    }

    /// Where the run is kept, unless it is kept in memory.
    pub(crate) fn dir(&self) -> Option<&OwnDir> {
        self.dir.as_ref()
    }

    /// The file to sync, so that a sync need not hold the log. A log that has
    /// published nothing, or is kept in memory, has none.
    pub(crate) fn sync_handle(&self) -> Option<Arc<File>> {
        if let Storage::File(file) = &self.storage {
            Some(Arc::clone(file))
        } else {
            None
        }
    }

    /// The written lines past `from`.
    fn lines(&self, from: Cursor) -> io::Result<Lines> {
        let end = self.ledger.written.end;
        Ok(match &self.storage {
            Storage::Unpublished => Box::new(std::iter::empty()),
            Storage::File(_) => {
                let dir = self
                    .dir
                    .as_ref()
                    .expect("a log with a file has a directory");
                Box::new(read_lines(
                    dir.open(RECORD)?,
                    &dir.path().join(RECORD),
                    from,
                    end,
                )?)
            }
            #[cfg(test)]
            Storage::Fileless(image) => Box::new(read_lines(
                io::Cursor::new(image.clone()),
                &PathBuf::from(RECORD),
                from,
                end,
            )?),
        })
    }

    /// `agent`'s slices of the lines past `after`, up to line `until`;
    /// `last_agent` is the line of its latest slice before them.
    pub(crate) fn since(
        &self,
        agent: AgentId,
        after: Option<Cursor>,
        last_agent: u64,
        until: Option<u64>,
    ) -> io::Result<impl Iterator<Item = ReadStep> + use<>> {
        let from = after.unwrap_or_else(Cursor::start);
        let written = self.ledger.written.commit;
        let limit = until.map_or(written, |line| line.min(written));
        let lines = (from.commit < limit)
            .then(|| self.lines(from))
            .transpose()?;
        let mut prev = last_agent;
        Ok((from.commit..limit)
            .zip(lines.into_iter().flatten())
            .map(move |(_, line)| {
                let line = line?;
                let cursor = line.cursor();
                let slice = (cursor.commit > prev)
                    .then(|| line.slice_for(agent, prev))
                    .flatten();
                if slice.is_some() {
                    prev = cursor.commit;
                }
                Ok((cursor, slice))
            }))
    }

    /// `agent`'s records through `certified`, once its latest line is among them.
    pub(crate) fn snapshot(&self, agent: AgentId, certified: Cursor) -> io::Result<Snapshot> {
        if self
            .node(agent)
            .is_none_or(|node| node.last > certified.commit)
        {
            return Err(io::Error::other(
                "this agent's transcript is not synced yet; wait for its next boundary, then retry /export",
            ));
        }
        let dir = self
            .dir()
            .ok_or_else(|| io::Error::other("no record file is available"))?;
        Ok(Snapshot::bounded(
            dir.open(RECORD)?,
            dir.path().join(RECORD),
            agent,
            certified,
        ))
    }

    /// `agent`'s state as replaying the run's lines gives it.
    #[cfg(test)]
    pub(crate) fn replayed(&self, agent: AgentId) -> ControlState {
        let mut forest = Forest::default();
        let mut states = BTreeMap::<AgentId, ControlState>::new();
        for line in self.lines(Cursor::start()).expect("the run log reads") {
            let line = line.map_err(io::Error::from).expect("a sealed line");
            let stepped = line
                .line
                .apply(&Pre {
                    number: line.number,
                    stamp: line.at_unix_ms,
                    forest: &forest,
                    states: states.iter().map(|(&id, state)| (id, state)).collect(),
                    context: None,
                })
                .expect("the run holds lines that apply");
            forest.install(stepped.delta);
            states.extend(stepped.touched);
        }
        states.remove(&agent).expect("the run births the agent")
    }

    /// Let only `bytes` more reach the file.
    #[cfg(test)]
    pub(crate) fn fail_after(&mut self, bytes: usize) {
        self.fail_after = Some(bytes);
    }
}

/// A fixed certified prefix, projected onto one agent.
pub(crate) struct Snapshot {
    file: File,
    path: PathBuf,
    agent: AgentId,
    until: Cursor,
}

impl Snapshot {
    pub(crate) fn bounded(file: File, path: PathBuf, agent: AgentId, until: Cursor) -> Self {
        Self {
            file,
            path,
            agent,
            until,
        }
    }

    pub(crate) fn records(
        &self,
    ) -> io::Result<impl Iterator<Item = io::Result<Recorded<Record>>> + use<>> {
        let agent = self.agent;
        let lines = read_lines(
            self.file.try_clone()?,
            &self.path,
            Cursor::start(),
            self.until.end,
        )?;
        let mut prev = 0;
        Ok(lines.flat_map(move |line| match line {
            Ok(line) => match line.slice_for(agent, prev) {
                Some(slice) => {
                    prev = slice.number();
                    slice.into_records().into_iter().map(Ok).collect()
                }
                None => Vec::new(),
            },
            Err(error) => vec![Err(error.into())],
        }))
    }
}

/// Reads one recorded transcript row back by its locus.
pub(super) struct LocusReader {
    file: File,
}

impl LocusReader {
    pub(super) fn new(file: File) -> Self {
        Self { file }
    }

    pub(super) fn record(
        &mut self,
        source: AgentId,
        locus: &Locus,
    ) -> Result<Recorded<Transcript>, RecordReadFailure> {
        let number = locus.seq().commit();
        let index = locus.seq().index();
        let record = self
            .line_at(locus)?
            .records()
            .into_iter()
            .nth(index)
            .ok_or_else(|| RecordReadFailure::MissingLocusRecord {
                commit: number.into(),
                index: index.into(),
            })?;
        if record.agent() != source {
            return Err(RecordReadFailure::LocusAgentMismatch {
                expected: source.get().into(),
                found: record.agent().get().into(),
            });
        }
        match record.value() {
            Record::Transcript(row) => Ok(record.with_value(row.clone())),
            Record::Control(_) | Record::Display(_) | Record::Forensic(_) => {
                Err(RecordReadFailure::NonTranscriptRecord)
            }
        }
    }

    fn line_at(&mut self, locus: &Locus) -> Result<PhysicalLine, RecordReadFailure> {
        let number = locus.seq().commit();
        let bytes = locus.bytes();
        let mismatch = || RecordReadFailure::LocusSealMismatch(number.into());
        let read_failed = |error: io::Error| RecordReadFailure::Io(ral_core::io::failure(&error));
        let len = bytes.end.checked_sub(bytes.start).ok_or_else(mismatch)?;
        let _ = self
            .file
            .seek(SeekFrom::Start(bytes.start))
            .map_err(read_failed)?;
        let mut buf = Vec::new();
        let read = Read::by_ref(&mut self.file)
            .take(len)
            .read_to_end(&mut buf)
            .map_err(read_failed)?;
        if read as u64 != len {
            return Err(mismatch());
        }
        let text = buf.strip_suffix(b"\n").ok_or_else(mismatch)?;
        let sealed = unseal(text).map_err(|_| mismatch())?;
        if sealed.sum != locus.sum() {
            return Err(mismatch());
        }
        PhysicalLine::decode(&sealed, number, bytes).map_err(|error| RecordReadFailure::Line {
            commit: number.into(),
            cause: error.into(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
