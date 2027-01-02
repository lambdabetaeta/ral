//! Physical lines, and the log as a value.

use super::context::Context;
use super::decision::{Decision, LineEffect, PreState};
use super::recover::{Recovered, Unwritten, failed};
use super::{
    AgentId, Brief, Cause, Checksum, Commit, Control, ControlState, Cursor, Forensic, Forest, Line,
    Locus, Node, NonEmpty, Post, PostId, PostingId, RECORD, Record, Recorded, RecordedFolder,
    Refusal, RemoteEngine, Sandbox, Seq, ShellLocation, Started, Transcript, fold_transcripts,
    transcript_witness,
};
use crate::failure::{
    ExarchFailure, RecordLineFailure, RecordReadFailure, RecordingFailure, RecordingStage,
};
use crate::policy::Profile;
use crate::provider::Usage;
use ral_core::data::json::decode_structural;
use ral_core::fact::{DecodeFailure, JsonSyntaxFailure};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

mod raw;
#[cfg(test)]
use raw::seal;
#[cfg(test)]
pub(crate) use raw::tests::sample_lines;
use raw::{enclose, encode, unseal};

#[derive(Debug)]
enum Unsealed {
    Syntax(JsonSyntaxFailure),
    Shape(DecodeFailure),
    Sum { sealed: String, actual: Checksum },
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
    sum: Checksum,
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
        let raw::Body { at_unix_ms, line } =
            decode_structural(sealed.body()).map_err(Unsealed::Records)?;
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
}

/// `records`, one line's, cut into one slice per agent in order of first
/// appearance.
fn slices(records: Vec<Recorded<Record>>) -> Vec<Commit> {
    let mut slices: Vec<Commit> = Vec::new();
    for record in records {
        let agent = record.agent();
        match slices.iter_mut().find(|slice| slice.agent() == agent) {
            Some(slice) => slice.0.rest.push(record),
            None => slices.push(Commit(NonEmpty::one(record))),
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
                .ok_or_else(|| io::Error::other("log line number overflow"))?;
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
                        format!("line {number} of {path} {cause}"),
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

/// The slices of each line after `from` and up to `to`, folded into nothing.
pub(crate) fn commits(
    file: &mut File,
    from: Cursor,
    to: Cursor,
) -> io::Result<impl Iterator<Item = io::Result<Vec<Commit>>>> {
    let lines = read_lines(file, RECORD.as_ref(), from, to.end)?;
    Ok(lines.map(|line| Ok(slices(line?.records()))))
}

#[cfg(test)]
pub(crate) fn commit_line(line: &Line) -> Vec<u8> {
    seal(0, line).1
}

pub(crate) fn parse_line(bytes: &[u8]) -> Option<(Checksum, Line)> {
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

    /// The writer of the log in `dir` failed at `stage`.
    pub(crate) fn recording(dir: &OwnDir, stage: RecordingStage, error: &io::Error) -> Self {
        Self::new(
            Cause::Recording(RecordingFailure::Recording {
                record: ral_core::path::shown(dir.path().join(RECORD)),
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
        write!(f, "{failure}")?;
        for hint in failure.advice() {
            write!(f, "; {hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Unavailable {}

impl From<Unavailable> for ExarchFailure {
    fn from(why: Unavailable) -> Self {
        Self::Recording(why.failure())
    }
}

impl From<Unavailable> for io::Error {
    fn from(failure: Unavailable) -> Self {
        Self::new(failure.kind(), failure)
    }
}

/// The folds of every accepted line. Closed agents keep their state.
pub(crate) struct Ledger {
    written: Cursor,
    forest: Forest,
    agents: BTreeMap<AgentId, ControlState>,
    /// The last line in which a human said anything to an agent, or zero.
    spoken: u64,
    /// The post on the board that each line of a post or a payment names.
    posts: BTreeMap<PostId, PostingId>,
    /// The agent that was last told of the folders, all of them.
    briefed: Option<AgentId>,
    usage: Usage,
    /// The agents whose last request has had no end.
    asking: BTreeSet<AgentId>,
}

/// Encode `line` as the one after `written`.
fn seal_next(written: Cursor, line: Line, at: u64) -> io::Result<(Vec<u8>, PhysicalLine)> {
    let number = written
        .commit
        .checked_add(1)
        .ok_or_else(|| io::Error::other("log line number overflow"))?;
    let body = encode(at, &line);
    let (sum, mut bytes) = enclose(&body);
    bytes.push(b'\n');
    let start = written.end;
    let end = start
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| io::Error::other("log byte offset overflow"))?;
    let line = PhysicalLine {
        number,
        bytes: start..end,
        sum,
        at_unix_ms: at,
        line,
    };
    Ok((bytes, line))
}

impl Ledger {
    pub(crate) fn new() -> Self {
        Self {
            written: Cursor::start(),
            forest: Forest::default(),
            agents: BTreeMap::new(),
            spoken: 0,
            posts: BTreeMap::new(),
            briefed: None,
            usage: Usage::default(),
            asking: BTreeSet::new(),
        }
    }

    /// Fold in the next stored line, its newline included: its slices, shown to
    /// `before` with the state that the line is applied to. A line that is
    /// refused changes nothing.
    ///
    /// # Errors
    /// The line is incomplete, damaged, or not one the lines before it allow.
    pub(crate) fn read(
        &mut self,
        line: &[u8],
        before: impl FnOnce(&Self, &[Commit]),
    ) -> io::Result<Vec<Commit>> {
        let number = self.written.next();
        let invalid = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
        let text = line.strip_suffix(b"\n").ok_or_else(|| {
            invalid(format!(
                "line {number} of the log has no terminating newline"
            ))
        })?;
        let bytes = self.written.end..self.written.end + line.len() as u64;
        let line = PhysicalLine::parse(number, bytes, text).map_err(|fault| {
            let cause = RecordLineFailure::from(fault);
            invalid(format!("line {number} of the log {cause}"))
        })?;
        self.accept(&line, before)
            .map_err(|refusal| invalid(refusal.to_string()))
    }

    fn accept(
        &mut self,
        line: &PhysicalLine,
        before: impl FnOnce(&Self, &[Commit]),
    ) -> Result<Vec<Commit>, Refusal> {
        let stepped = line.line.apply(&self.pre(line.at_unix_ms))?;
        let commits = slices(line.records());
        before(self, &commits);
        self.step(line.cursor(), stepped, &commits);
        Ok(commits)
    }

    /// The state the next line is applied to.
    fn pre(&self, at: u64) -> PreState<'_> {
        PreState {
            number: self.written.commit.saturating_add(1),
            stamp: at,
            forest: &self.forest,
            states: &self.agents,
        }
    }

    pub(crate) fn written(&self) -> Cursor {
        self.written
    }

    pub(crate) fn forest(&self) -> &Forest {
        &self.forest
    }

    pub(crate) fn control(&self, agent: AgentId) -> Option<&ControlState> {
        self.agents.get(&agent)
    }

    /// `agent`'s pending post `id`.
    pub(crate) fn post(&self, agent: AgentId, id: PostId) -> Option<&Post> {
        self.control(agent)?.mail().post(id)
    }

    /// The open agents without a parent that are not dismissed, ascending.
    pub(crate) fn present_roots(&self) -> impl Iterator<Item = AgentId> {
        (self.forest.open_roots())
            .filter(|&id| !(self.control(id)).is_some_and(|control| control.mail().is_dismissed()))
    }

    /// Whether an open helper of `agent` owes it a reply.
    pub(crate) fn waits(&self, agent: AgentId) -> bool {
        self.forest.iter().any(|(id, node)| {
            node.is_open()
                && node.lineage.parent() == Some(agent)
                && self
                    .control(id)
                    .is_some_and(|control| control.mail().owes(Some(agent)))
        })
    }

    /// The state of the agent that was last told of the folders, which has them as they stand.
    fn told(&self) -> Option<&ControlState> {
        self.control(self.briefed?)
    }

    /// The last line in which a human said anything to an agent, or zero.
    pub(crate) fn spoken(&self) -> u64 {
        self.spoken
    }

    /// The greatest post on the board that a line has named, or zero.
    pub(crate) fn postings(&self) -> PostingId {
        let last = self.posts.last_key_value();
        last.map_or_default(|(_, &post)| post)
    }

    /// What all its lines say was spent.
    pub(crate) fn usage(&self) -> Usage {
        self.usage
    }

    /// As [`Self::usage`], with each request still without an end counted as unreported.
    pub(crate) fn spent(&self) -> Usage {
        let mut spent = self.usage;
        spent.unreported += u32::try_from(self.asking.len()).unwrap_or(u32::MAX);
        spent
    }

    /// Step the folds over an applied line that ends at `written`.
    fn step(&mut self, written: Cursor, stepped: LineEffect, commits: &[Commit]) {
        self.written = written;
        if let Some(post) = stepped.posting {
            let _ = self.posts.insert(PostId::at(written.commit), post);
        }
        for row in commits.iter().flat_map(Commit::records) {
            let agent = row.agent();
            match row.value() {
                Record::Control(Control::Briefed(_)) => self.briefed = Some(agent),
                Record::Control(Control::Posted(post)) if post.is_spoken() => {
                    self.spoken = written.commit;
                }
                Record::Forensic(Forensic::TurnStarted { .. }) => _ = self.asking.insert(agent),
                Record::Transcript(Transcript::AssistantMessage { .. })
                | Record::Forensic(Forensic::ProviderError { .. } | Forensic::Cancelled) => {
                    _ = self.asking.remove(&agent);
                }
                Record::Control(Control::SessionClosed | Control::SessionResumed { .. }) => {
                    self.usage.unreported += u32::from(self.asking.remove(&agent));
                }
                Record::Forensic(Forensic::UsageDelta { usage, .. }) => self.usage += *usage,
                Record::Transcript(_)
                | Record::Control(_)
                | Record::Display(_)
                | Record::Forensic(_) => {}
            }
        }
        self.forest.install(stepped.delta);
        self.agents.extend(stepped.touched);
    }
}

/// Replay state kept separately from the folds for each agent.
pub(crate) struct AgentActivity {
    pub(crate) started: Started,
    /// The stamp of its birth, then of its latest job, input, reply or dispatch.
    pub(crate) last_activity: u64,
}

/// The folds of an accepted prefix of a log.
pub(crate) struct Replay {
    ledger: Ledger,
    /// The transcripts of the open agents.
    contexts: BTreeMap<AgentId, Context>,
    heads: BTreeMap<AgentId, AgentActivity>,
    location: ShellLocation,
    sandbox: Option<Sandbox>,
    engines: Vec<RemoteEngine>,
    dir: OwnDir,
}

impl Replay {
    /// As [`Ledger::spoken`].
    pub(crate) fn spoken(&self) -> u64 {
        self.ledger.spoken()
    }

    /// As [`Ledger::postings`].
    pub(crate) fn postings(&self) -> PostingId {
        self.ledger.postings()
    }

    /// The replay of no line, of the log in `dir`.
    pub(crate) fn new(dir: OwnDir) -> Self {
        Self {
            ledger: Ledger::new(),
            contexts: BTreeMap::new(),
            heads: BTreeMap::new(),
            location: ShellLocation::Here,
            sandbox: None,
            engines: Vec::new(),
            dir,
        }
    }

    /// Fold `line` in: its slices. A refusal leaves the folds part-stepped, so
    /// the replay must then be given up.
    pub(super) fn accept(&mut self, line: &PhysicalLine) -> Result<Vec<Commit>, Refusal> {
        let (act, at) = (line.line(), line.at_unix_ms());
        let newborn = act.newborn();
        let commits = self.ledger.accept(line, |_, _| {})?;
        if let Some((id, started, inherits)) = newborn {
            let rows = commits.iter().filter(|commit| commit.agent() == id);
            let rows = rows.flat_map(Commit::records);
            // A birth shows its actor no transcript row, so this is the
            // actor's context as it stood before the line.
            let actor = inherits.map(|actor| &self.contexts[&actor]);
            let began = started.began.as_deref();
            let context = Context::born(id, self.dir.clone(), rows, actor, began)?;
            let _ = self.contexts.insert(id, context);
            let head = AgentActivity {
                started: started.clone(),
                last_activity: at,
            };
            let _ = self.heads.insert(id, head);
        }
        if let Line::Decision(Decision::Start {
            place,
            machine,
            tools,
            ..
        }) = act
        {
            self.location = ShellLocation::of(place.as_ref(), *machine, *tools);
        }
        for commit in &commits {
            for row in commit.records() {
                if let Record::Control(Control::EngineMade(engine)) = row.value() {
                    // An earlier process's engines were ended, or reported, when this one began.
                    self.engines.retain(|earlier| earlier.is_beside(engine));
                    self.engines.push(engine.clone());
                }
                if let Record::Control(Control::Sandboxed(sandbox)) = row.value() {
                    self.sandbox = Some(sandbox.clone());
                }
            }
            let id = commit.agent();
            if newborn.is_none_or(|(born, ..)| born != id)
                && let Some(context) = self.contexts.get_mut(&id)
            {
                fold_transcripts(context, commit.records())?;
            }
            if commit.records().iter().any(|row| {
                matches!(
                    row.value(),
                    Record::Control(Control::JobOpened | Control::Taken { .. })
                        | Record::Transcript(
                            Transcript::AssistantMessage { .. } | Transcript::ToolDispatched { .. }
                        )
                )
            }) {
                self.heads
                    .get_mut(&id)
                    .expect("an applied line shows rows to born agents")
                    .last_activity = at;
            }
        }
        let forest = &self.ledger.forest;
        self.contexts
            .retain(|&id, _| forest.get(id).is_some_and(|node| node.is_open()));
        Ok(commits)
    }

    pub(crate) fn written(&self) -> Cursor {
        self.ledger.written()
    }

    pub(crate) fn dir(&self) -> &OwnDir {
        &self.dir
    }

    pub(crate) fn location(&self) -> &ShellLocation {
        &self.location
    }

    /// The folders that a resume may share: none where the log has no brief.
    #[cfg_attr(not(feature = "vm"), allow(dead_code, reason = "no machine"))]
    pub(crate) fn shared(&self) -> Vec<RecordedFolder> {
        let told = self.ledger.told().into_iter();
        told.flat_map(ControlState::shared).cloned().collect()
    }

    /// The profile that an app's was last told of its folders under.
    pub(crate) fn profile(&self) -> Option<Profile> {
        self.ledger.told()?.brief()?.profile
    }

    /// The last recorded sandbox, if any.
    pub(crate) fn sandbox(&self) -> Option<&Sandbox> {
        self.sandbox.as_ref()
    }

    /// Every engine there since the exarchate was last started or resumed.
    #[cfg(unix)]
    pub(crate) fn engines(&self) -> &[RemoteEngine] {
        &self.engines
    }

    pub(crate) fn forest(&self) -> &Forest {
        self.ledger.forest()
    }

    #[cfg(test)]
    pub(crate) fn usage(&self) -> Usage {
        self.ledger.usage()
    }

    /// As [`Ledger::present_roots`].
    pub(crate) fn present_roots(&self) -> impl Iterator<Item = AgentId> {
        self.ledger.present_roots()
    }

    /// The open agents, parents before their children.
    pub(crate) fn open(&self) -> impl DoubleEndedIterator<Item = AgentId> {
        self.ledger
            .forest
            .iter()
            .filter_map(|(id, node)| node.is_open().then_some(id))
    }

    /// The state of the born agent `id`.
    pub(crate) fn control(&self, id: AgentId) -> &ControlState {
        self.ledger.control(id).expect("a born agent")
    }

    /// The head of the born agent `id`.
    pub(crate) fn head(&self, id: AgentId) -> &AgentActivity {
        &self.heads[&id]
    }

    #[cfg(test)]
    pub(crate) fn head_mut(&mut self, id: AgentId) -> &mut AgentActivity {
        self.heads.get_mut(&id).expect("a born agent")
    }

    /// The transcript of `id`, while it is open.
    pub(crate) fn context(&self, id: AgentId) -> Option<&Context> {
        self.contexts.get(&id)
    }
}

/// Lines accepted and sealed in memory, with real loci.
pub(crate) struct Draft {
    pub(super) replay: Replay,
    /// The stamp of every line.
    at: u64,
    bytes: Vec<u8>,
}

impl Draft {
    /// A draft of the lines that follow `replay`'s.
    pub(crate) fn new(replay: Replay, at: u64) -> Self {
        Self {
            replay,
            at,
            bytes: Vec::new(),
        }
    }

    /// The draft of an exarchate in `dir` that does not yet exist.
    pub(crate) fn starting(dir: &OwnDir, at: u64) -> Self {
        Self::new(Replay::new(dir.clone()), at)
    }

    /// Accept `line` as [`Log::append`] would, without writing it. A refused
    /// draft must be given up.
    pub(crate) fn push(&mut self, line: Line) -> Result<Vec<Commit>, Refusal> {
        let written = self.replay.written();
        let (bytes, sealed) = seal_next(written, line, self.at).map_err(|error| {
            let number = written.commit.saturating_add(1);
            Refusal::at(Seq::new(number, 0), error.to_string())
        })?;
        let commits = self.replay.accept(&sealed)?;
        self.bytes.extend_from_slice(&bytes);
        Ok(commits)
    }

    /// The state the next line is applied to.
    pub(super) fn pre(&self) -> PreState<'_> {
        self.replay.ledger.pre(self.at)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The log of `file`, which holds every line of this draft durably and is
    /// positioned at its end.
    pub(crate) fn install(self, file: File) -> Recovered {
        let written = self.replay.written();
        let Replay {
            ledger,
            contexts,
            dir,
            heads: _,
            location: _,
            sandbox: _,
            engines: _,
        } = self.replay;
        crate::crash::certified(&dir, written.commit, written.end);
        Recovered {
            log: Log::new(dir, file, ledger),
            contexts,
        }
    }

    /// Publish the draft as a new exarchate's record, atomically.
    pub(crate) fn publish(self) -> Result<Recovered, Unwritten> {
        let dir = self.replay.dir();
        let write = || dir.write_new(RECORD, &self.bytes, Visibility::Private);
        #[cfg(not(any(test, feature = "test-util")))]
        let publication = write();
        #[cfg(any(test, feature = "test-util"))]
        let publication = ral_core::test_access::on_landing(
            || crate::crash::hit(crate::crash::Point::StartStaged),
            write,
        );
        match publication {
            Ok(file) => {
                crate::crash::hit(crate::crash::Point::StartPublished);
                Ok(self.install(file))
            }
            Err(error) => {
                let error = failed(dir, RecordingStage::Append, &error.into());
                Err(match dir.try_stat(RECORD) {
                    Ok(None) => Unwritten::Untouched(error),
                    Ok(Some(_)) | Err(_) => Unwritten::Uncertain(error),
                })
            }
        }
    }
}

/// The single writer of an exarchate.
pub(crate) struct Log {
    ledger: Ledger,
    dir: OwnDir,
    file: Arc<File>,
    #[cfg(test)]
    fail_after: Option<usize>,
}

/// One accepted and written line.
pub(crate) struct Appended {
    pub(crate) number: u64,
    /// One slice per agent the line shows rows to, in the order it first does.
    pub(crate) commits: Vec<Commit>,
}

#[derive(Debug)]
pub(crate) enum AppendError {
    /// Nothing was written.
    Refused(Refusal),
    /// The file may hold a partial line, so nothing more may be appended.
    Failed(io::Error),
}

impl From<Refusal> for AppendError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl Log {
    fn new(dir: OwnDir, file: File, ledger: Ledger) -> Self {
        Self {
            ledger,
            dir,
            file: Arc::new(file),
            #[cfg(test)]
            fail_after: None,
        }
    }

    /// The state the next line is applied to.
    pub(crate) fn pre(&self, at: u64) -> PreState<'_> {
        self.ledger.pre(at)
    }

    /// Apply, seal, check and write `line`, then step the folds and `context`,
    /// which admits the line's transcript rows. A refusal changes nothing.
    pub(crate) fn append(
        &mut self,
        line: Line,
        context: Option<&mut Context>,
        at: u64,
    ) -> Result<Appended, AppendError> {
        let stepped = line.apply(&self.pre(at))?;
        let (bytes, sealed) =
            seal_next(self.ledger.written, line, at).map_err(AppendError::Failed)?;
        let records = sealed.records();
        let newborn = sealed.line.newborn().map(|(id, ..)| id);
        let transcripts: Vec<_> = records
            .iter()
            .filter(|record| Some(record.agent()) != newborn)
            .filter_map(transcript_witness)
            .collect();
        admit_transcripts(&transcripts, context.as_deref())?;
        #[cfg(test)]
        let reaching = self.fail_after.as_mut().map_or(bytes.len(), |remaining| {
            let limit = bytes.len().min(*remaining);
            *remaining -= limit;
            limit
        });
        #[cfg(not(test))]
        let reaching = bytes.len();
        write_through(&self.file, &bytes, reaching).map_err(AppendError::Failed)?;
        if let Some(context) = context {
            for row in transcripts {
                context
                    .step_transcript(row)
                    .expect("the context admitted its rows");
            }
        }
        let commits = slices(records);
        self.ledger.step(sealed.cursor(), stepped, &commits);
        Ok(Appended {
            number: sealed.number,
            commits,
        })
    }

    /// A fresh agent ID.
    pub(crate) fn allocate(&mut self) -> Result<AgentId, Refusal> {
        let number = self.ledger.written.commit.saturating_add(1);
        self.ledger
            .forest
            .allocate()
            .ok_or_else(|| Refusal::at(Seq::new(number, 0), "agent ID space exhausted"))
    }

    pub(crate) fn written(&self) -> Cursor {
        self.ledger.written()
    }

    /// As [`Ledger::spent`].
    pub(crate) fn spent(&self) -> Usage {
        self.ledger.spent()
    }

    /// As [`Ledger::spoken`].
    pub(crate) fn spoken(&self) -> u64 {
        self.ledger.spoken()
    }

    /// As [`Ledger::postings`].
    pub(crate) fn postings(&self) -> PostingId {
        self.ledger.postings()
    }

    pub(crate) fn forest(&self) -> &Forest {
        self.ledger.forest()
    }

    pub(crate) fn node(&self, agent: AgentId) -> Option<&Node> {
        self.ledger.forest().get(agent)
    }

    /// Whether an open helper of `agent` owes it a reply.
    pub(crate) fn waits(&self, agent: AgentId) -> bool {
        self.ledger.waits(agent)
    }

    /// The newest agent that was born with `name`, ended ones too.
    pub(crate) fn bearer(&self, name: &str) -> Option<AgentId> {
        (self.forest().iter().rev())
            .find_map(|(id, _)| (&*self.control(id)?.name == name).then_some(id))
    }

    /// The newest helper of `parent`'s epoch that bears `name`, ended ones too.
    pub(crate) fn helper_of(&self, parent: AgentId, name: &str) -> Option<AgentId> {
        let epoch = self.node(parent)?.epoch;
        (self.forest().iter().rev())
            .filter(|(_, node)| node.lineage.parent() == Some(parent) && node.birth > epoch)
            .find_map(|(id, _)| (&*self.control(id)?.name == name).then_some(id))
    }

    pub(crate) fn post(&self, agent: AgentId, id: PostId) -> Option<&Post> {
        self.ledger.post(agent, id)
    }

    /// The post on the board that `line` names.
    pub(crate) fn post_of(&self, line: PostId) -> Option<PostingId> {
        self.ledger.posts.get(&line).copied()
    }

    /// The folders as they stand, for every agent.
    pub(crate) fn brief(&self) -> Option<&Arc<Brief>> {
        self.ledger.told()?.brief()
    }

    pub(crate) fn control(&self, agent: AgentId) -> Option<&ControlState> {
        self.ledger.control(agent)
    }

    /// `agent` and its open descendants.
    pub(crate) fn subtree(&self, agent: AgentId) -> Vec<AgentId> {
        self.ledger.forest.subtree(agent)
    }

    /// The exarchate's directory.
    pub(crate) fn dir(&self) -> &OwnDir {
        &self.dir
    }

    /// The sync of the lines written so far, to run without holding the log.
    pub(crate) fn syncer(&self) -> impl FnOnce() -> io::Result<()> + use<> {
        let file = Arc::clone(&self.file);
        move || ral_core::own::sync_file(&file)
    }

    /// `agent`'s state as replaying the log's lines gives it.
    #[cfg(test)]
    pub(crate) fn replayed(&self, agent: AgentId) -> ControlState {
        let written = usize::try_from(self.written().end).expect("the log fits in memory");
        let log = self.dir.read(RECORD).expect("the log reads");
        let mut ledger = Ledger::new();
        for line in log[..written].split_inclusive(|&byte| byte == b'\n') {
            drop(
                ledger
                    .read(line, |_, _| {})
                    .expect("the log holds lines that apply"),
            );
        }
        ledger
            .control(agent)
            .expect("the log births the agent")
            .clone()
    }

    /// Let only `bytes` more reach the file.
    #[cfg(test)]
    pub(crate) fn fail_after(&mut self, bytes: usize) {
        self.fail_after = Some(bytes);
    }
}

/// Write `bytes` to `file`, letting only the first `reaching` through; all of
/// them, but where a test cuts the write short.
pub(super) fn write_through(mut file: &File, bytes: &[u8], reaching: usize) -> io::Result<()> {
    file.write_all(&bytes[..reaching])?;
    if reaching == bytes.len() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "injected record write failure",
        ))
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
