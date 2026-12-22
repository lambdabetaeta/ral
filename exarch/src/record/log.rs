//! Physical lines and the single writer of a run.

use super::context::Context;
use super::decision::Pre;
use super::forest::End;
use super::seam::Reader;
use super::{
    AgentId, Born, Cause, Commit, ControlState, Cursor, Decision, Forensic, Forest, Line, LocalRow,
    Locus, NonEmpty, Publish, RECORD, Record, Recorded, Refusal, Resumed, Seq, Sum, Transcript,
    Transient,
};
use crate::app::now_unix_ms;
use crate::failure::{
    ExarchFailure, RecordLineFailure, RecordReadFailure, RecordingFailure, RecordingStage,
};
use crate::provider::Usage;
use ral_core::fact::{DecodeFailure, JsonEncodeFailure, JsonSyntaxFailure, Reason};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use ral_core::process::{CancelCause, FirstFailure, ScopeNode, SessionScope};
use ral_core::sync::LockExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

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

type CutWake = Box<dyn Fn(Option<AgentId>) + Send + Sync>;
pub(super) type ReadStep = io::Result<(Cursor, Option<Commit>)>;

pub(super) struct Log {
    dir: Option<OwnDir>,
    inner: Mutex<Inner>,
    syncing: Mutex<Syncing>,
    failure: FirstFailure<Arc<Failure>>,
    cut_wake: OnceLock<CutWake>,
    #[cfg(test)]
    sync_count: AtomicU64,
}

#[derive(Default)]
struct Syncing {
    #[cfg(test)]
    before: Option<Box<dyn FnOnce() -> io::Result<()> + Send>>,
}

enum Storage {
    Unpublished,
    File(Arc<File>),
    #[cfg(test)]
    Fileless(Vec<PhysicalLine>),
}

enum RootSeal {
    Live(ScopeNode),
    Cut(Arc<Failure>),
}

struct Inner {
    storage: Storage,
    sink: Option<Box<dyn Publish>>,
    written: Cursor,
    certified: Cursor,
    forest: Forest,
    attached: BTreeSet<AgentId>,
    roots: BTreeMap<AgentId, RootSeal>,
    sealed: bool,
    #[cfg(test)]
    fail_after: Option<usize>,
}

impl Inner {
    fn writable(&self, agent: AgentId) -> bool {
        !self.sealed
            && self.forest.get(agent).is_some_and(|node| {
                node.is_open() && !matches!(self.roots.get(&node.root), Some(RootSeal::Cut(_)))
            })
    }

    fn cut(&self, agent: AgentId) -> Option<&Arc<Failure>> {
        let root = self.forest.get(agent)?.root;
        match self.roots.get(&root)? {
            RootSeal::Cut(cut) => Some(cut),
            RootSeal::Live(_) => None,
        }
    }

    fn publish(&mut self, slices: &[Commit]) {
        let mut published = Vec::new();
        let mut usage = Usage::default();
        for slice in slices {
            let agent = slice.agent();
            for record in slice.records() {
                if let Record::Forensic(Forensic::UsageDelta { usage: delta, .. }) = record.value()
                {
                    usage += *delta;
                }
            }
            if self.attached.contains(&agent) {
                published.push(slice.clone());
                if self.forest.get(agent).is_some_and(|node| !node.is_open()) {
                    let _ = self.attached.remove(&agent);
                    if matches!(self.roots.get(&agent), Some(RootSeal::Live(_))) {
                        drop(self.roots.remove(&agent));
                    }
                }
            }
        }
        if let Some(sink) = &self.sink {
            sink.usage(usage);
            if let Some(published) = NonEmpty::collect(published) {
                sink.commit(published);
            }
        }
    }

    /// An agent that exists takes no line once it is closed, cut or the run sealed.
    fn admit(&self, agents: &[AgentId]) -> Result<(), Unavailable> {
        if agents
            .iter()
            .any(|&id| self.forest.get(id).is_some() && !self.writable(id))
        {
            return Err(Unavailable::Ended);
        }
        Ok(())
    }

    fn seal_root(&mut self, root: AgentId, failure: Arc<Failure>) -> Option<ScopeNode> {
        if matches!(self.roots.get(&root), Some(RootSeal::Cut(_))) {
            return None;
        }
        self.attached
            .retain(|&id| self.forest.get(id).is_some_and(|node| node.root != root));
        match self.roots.insert(root, RootSeal::Cut(failure)) {
            Some(RootSeal::Live(scope)) => Some(scope),
            Some(RootSeal::Cut(_)) | None => None,
        }
    }
}

impl Log {
    fn new(
        dir: Option<OwnDir>,
        storage: Storage,
        written: Cursor,
        forest: Forest,
        sink: Option<Box<dyn Publish>>,
    ) -> Self {
        Self {
            dir,
            inner: Mutex::new(Inner {
                storage,
                sink,
                written,
                forest,
                certified: Cursor::start(),
                attached: BTreeSet::new(),
                roots: BTreeMap::new(),
                sealed: false,
                #[cfg(test)]
                fail_after: None,
            }),
            syncing: Mutex::default(),
            failure: FirstFailure::default(),
            cut_wake: OnceLock::new(),
            #[cfg(test)]
            sync_count: AtomicU64::new(0),
        }
    }

    pub(super) fn founding(dir: &OwnDir, scope: &SessionScope, sink: Box<dyn Publish>) -> Self {
        let log = Self::new(
            Some(dir.clone()),
            Storage::Unpublished,
            Cursor::start(),
            Forest::default(),
            Some(sink),
        );
        log.failure.bind_root(scope);
        log
    }

    pub(super) fn reopen(
        dir: &OwnDir,
        mut file: File,
        written: Cursor,
        forest: Forest,
        scope: &SessionScope,
        sink: Box<dyn Publish>,
    ) -> io::Result<Self> {
        let _ = file.seek(SeekFrom::Start(written.end))?;
        let log = Self::new(
            Some(dir.clone()),
            Storage::File(Arc::new(file)),
            written,
            forest,
            Some(sink),
        );
        log.failure.bind_root(scope);
        Ok(log)
    }

    #[cfg(test)]
    pub(super) fn fileless() -> Self {
        Self::new(
            None,
            Storage::Fileless(Vec::new()),
            Cursor::start(),
            Forest::default(),
            None,
        )
    }

    pub(super) fn bind_cut_wake(&self, wake: impl Fn(Option<AgentId>) + Send + Sync + 'static) {
        assert!(
            self.cut_wake.set(Box::new(wake)).is_ok(),
            "one cut wake per run"
        );
    }

    pub(super) fn wake_cut(&self, root: Option<AgentId>) {
        if let Some(wake) = self.cut_wake.get() {
            wake(root);
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Inner>, Unavailable> {
        self.inner.lock_strict().map_err(|_| self.poisoned())
    }

    fn poisoned(&self) -> Unavailable {
        let failure = self.latch(RecordingStage::Append, ral_core::sync::Torn.into());
        self.wake_cut(None);
        failure
    }

    fn latch(&self, stage: RecordingStage, error: io::Error) -> Unavailable {
        let failure = self.failure.latch(Arc::new(Failure {
            kind: error.kind(),
            cause: Cause::Recording(RecordingFailure::Recording {
                record: self
                    .dir
                    .as_ref()
                    .map(|dir| ral_core::path::shown(dir.path().join(RECORD))),
                stage,
                cause: ral_core::io::failure(&error),
            }),
        }));
        drop(error);
        Unavailable::Failed(failure)
    }

    pub(super) fn fail(&self, stage: RecordingStage, error: io::Error) -> Unavailable {
        let inner = match self.lock() {
            Ok(inner) => inner,
            Err(failure) => return failure,
        };
        let failure = self.latch(stage, error);
        drop(inner);
        self.wake_cut(None);
        failure
    }

    pub(super) fn health(&self) -> Result<(), Unavailable> {
        if self.inner.is_poisoned() {
            return Err(self.poisoned());
        }
        self.failure
            .cause()
            .map_or(Ok(()), |failure| Err(Unavailable::Failed(failure)))
    }

    pub(super) fn fault(&self, agent: AgentId) -> Option<Arc<Failure>> {
        match self.lock() {
            Ok(inner) => self.failure.cause().or_else(|| inner.cut(agent).cloned()),
            Err(Unavailable::Failed(failure)) => Some(failure),
            Err(Unavailable::Ended) => None,
        }
    }

    pub(super) fn allocate(&self) -> Result<AgentId, Unavailable> {
        let mut inner = self.lock()?;
        self.health()?;
        if inner.sealed {
            return Err(Unavailable::Ended);
        }
        if let Some(id) = inner.forest.allocate() {
            return Ok(id);
        }
        let failure = self.latch(
            RecordingStage::Append,
            io::Error::other("run agent ID space exhausted"),
        );
        drop(inner);
        self.wake_cut(None);
        Err(failure)
    }

    pub(super) fn subtree(&self, target: AgentId) -> Result<Vec<AgentId>, Unavailable> {
        let inner = self.lock()?;
        self.health()?;
        Ok(inner.forest.subtree(target))
    }

    pub(super) fn has_head(&self, agent: AgentId) -> bool {
        self.lock()
            .is_ok_and(|inner| inner.forest.get(agent).is_some())
    }

    pub(super) fn closed_at(&self, agent: AgentId) -> Option<u64> {
        let inner = self.lock().ok()?;
        match inner.forest.get(agent)?.end {
            End::Closed(line) => Some(line),
            End::Open => None,
        }
    }

    pub(super) fn name_releasable(&self, agent: AgentId) -> bool {
        self.lock().is_ok_and(|inner| {
            self.health().is_ok()
                && inner.forest.get(agent).is_some_and(
                    |node| matches!(node.end, End::Closed(line) if line <= inner.certified.commit),
                )
        })
    }

    pub(super) fn seal_roots(&self, cuts: impl IntoIterator<Item = (AgentId, Cause)>) {
        if let Ok(mut inner) = self.lock() {
            for (root, cause) in cuts {
                drop(inner.seal_root(
                    root,
                    Arc::new(Failure {
                        cause,
                        kind: io::ErrorKind::BrokenPipe,
                    }),
                ));
            }
        }
    }

    pub(super) fn seal_run(&self) {
        if let Ok(mut inner) = self.lock() {
            inner.sealed = true;
            inner.attached.clear();
        }
    }

    pub(super) fn written(&self) -> Result<Cursor, Unavailable> {
        let inner = self.lock()?;
        self.health()?;
        Ok(inner.written)
    }

    pub(super) fn with_admission<T>(
        &self,
        agent: AgentId,
        scope: &ScopeNode,
        attached: bool,
        admit: impl FnOnce() -> T,
    ) -> Result<T, Unavailable> {
        let inner = self.lock()?;
        self.health()?;
        if inner.writable(agent)
            && !scope.is_cancelled()
            && (!attached || inner.attached.contains(&agent))
        {
            Ok(admit())
        } else {
            Err(Unavailable::Ended)
        }
    }

    pub(super) fn attach(
        &self,
        scope: &ScopeNode,
        reader: Reader,
        name: String,
        parent: Option<AgentId>,
        resumed: Option<Resumed>,
    ) -> Result<(), Unavailable> {
        let agent = reader.agent();
        let mut inner = self.lock()?;
        self.health()?;
        if !inner.writable(agent) || scope.is_cancelled() || inner.attached.contains(&agent) {
            return Err(Unavailable::Ended);
        }
        let node = inner.forest.get(agent).expect("writable agent exists");
        if node.birth > inner.certified.commit {
            return Err(Unavailable::Ended);
        }
        if agent == node.root {
            let _ = inner.roots.insert(agent, RootSeal::Live(scope.clone()));
        }
        if let Some(sink) = &inner.sink {
            sink.born(
                agent,
                Born {
                    cursor: inner.written,
                    through: inner.certified.commit,
                    name,
                    parent,
                    resumed,
                    reader,
                },
            );
        }
        let _ = inner.attached.insert(agent);
        drop(inner);
        Ok(())
    }

    pub(super) fn transient(&self, agent: AgentId, event: Transient) {
        if let Ok(inner) = self.lock()
            && self.health().is_ok()
            && inner.attached.contains(&agent)
            && let Some(sink) = &inner.sink
        {
            sink.transient(agent, event);
        }
    }

    pub(super) fn last(&self, agent: AgentId) -> Result<u64, Unavailable> {
        let inner = self.lock()?;
        self.health()?;
        inner
            .forest
            .get(agent)
            .map(|node| node.last)
            .ok_or(Unavailable::Ended)
    }

    pub(super) fn is_synced(&self, agent: AgentId) -> bool {
        self.lock().is_ok_and(|inner| {
            self.health().is_ok()
                && inner
                    .forest
                    .get(agent)
                    .is_some_and(|node| node.last <= inner.certified.commit)
        })
    }

    pub(super) fn sync_through(&self, target: u64) -> Result<(), Unavailable> {
        #[cfg(test)]
        let _ = self.sync_count.fetch_add(1, Ordering::Relaxed);
        self.ensure_synced(target)
    }

    pub(super) fn ensure_synced(&self, target: u64) -> Result<(), Unavailable> {
        {
            let inner = self.lock()?;
            self.health()?;
            if target <= inner.certified.commit {
                return Ok(());
            }
        }
        let lock_syncing = || {
            self.syncing
                .lock_strict()
                .map_err(|torn| self.fail(RecordingStage::Sync, torn.into()))
        };
        #[cfg(test)]
        let mut syncing = lock_syncing()?;
        #[cfg(not(test))]
        let syncing = lock_syncing()?;
        let (captured, file) = {
            let inner = self.lock()?;
            self.health()?;
            if target <= inner.certified.commit {
                return Ok(());
            }
            assert!(
                target <= inner.written.commit,
                "cannot certify an unwritten line"
            );
            let file = match &inner.storage {
                Storage::File(file) => Some(file.clone()),
                Storage::Unpublished => unreachable!("no unpublished lines"),
                #[cfg(test)]
                Storage::Fileless(_) => None,
            };
            (inner.written, file)
        };
        #[cfg(test)]
        if let Some(before) = syncing.before.take() {
            before().map_err(|error| self.fail(RecordingStage::Sync, error))?;
        }
        if let Some(file) = file {
            file.sync_data()
                .map_err(|error| self.fail(RecordingStage::Sync, error))?;
        }
        let mut inner = self.lock()?;
        self.health()?;
        inner.certified = captured;
        if let Some(sink) = &inner.sink {
            sink.synced(captured.commit);
        }
        drop(inner);
        #[cfg(any(test, feature = "test-util"))]
        if let Some(dir) = &self.dir {
            crate::crash::certified(dir, captured.commit, captured.end);
        }
        drop(syncing);
        Ok(())
    }

    pub(super) fn decide(
        &self,
        decision: Decision,
        held: BTreeMap<AgentId, &mut ControlState>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        let line = Line::Decision(decision);
        self.woken(self.write(held, line.agents(), context, at, |_| Ok(line)))
    }

    pub(super) fn decide_by(
        &self,
        agent: AgentId,
        build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
        held: BTreeMap<AgentId, &mut ControlState>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        self.woken(self.write(held, vec![agent], context, at, |pre| {
            build(pre).map(Line::Decision)
        }))
    }

    pub(super) fn local(
        &self,
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
        state: Option<&mut ControlState>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Commit, Unavailable> {
        let held = state.map(|state| (agent, state)).into_iter().collect();
        let line = Line::Local { agent, rows };
        let mut slices = self.woken(self.write(held, vec![agent], context, at, |_| Ok(line)))?;
        Ok(slices.pop().expect("a local line has one participant").0)
    }

    fn woken<T>(&self, result: Result<T, Unavailable>) -> Result<T, Unavailable> {
        result.inspect_err(|error| {
            if matches!(error, Unavailable::Failed(_)) {
                self.wake_cut(None);
            }
        })
    }

    fn next_number(&self, inner: &Inner) -> Result<u64, Unavailable> {
        inner.written.commit.checked_add(1).ok_or_else(|| {
            self.latch(
                RecordingStage::Append,
                io::Error::other("run line number overflow"),
            )
        })
    }

    /// Build, apply, seal and write one line under the lock. A refusal cuts the
    /// roots of the `named` agents and of those the line names. Each held
    /// agent's state steps in place; an agent born on the line returns its
    /// opened state beside its slice.
    fn write(
        &self,
        mut held: BTreeMap<AgentId, &mut ControlState>,
        mut named: Vec<AgentId>,
        context: Option<&mut Context>,
        at: Option<u64>,
        build: impl FnOnce(&Pre<'_>) -> Result<Line, Refusal>,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        let mut inner = self.lock()?;
        self.health()?;
        if inner.sealed {
            return Err(Unavailable::Ended);
        }
        inner.admit(&named)?;
        let at = at.unwrap_or_else(now_unix_ms);
        let number = self.next_number(&inner)?;
        let states: BTreeMap<_, _> = held
            .iter()
            .map(|(&id, state)| (id, (**state).clone()))
            .collect();
        let pre = Pre {
            number,
            stamp: at,
            forest: &inner.forest,
            states: &states,
            context: context.as_deref(),
        };
        let line = match build(&pre) {
            Ok(line) => line,
            Err(reason) => return Err(self.cut(inner, &named, &reason)),
        };
        inner.admit(&line.agents())?;
        named.extend(line.agents());
        let stepped = match line.apply(&pre) {
            Ok(stepped) => stepped,
            Err(reason) => return Err(self.cut(inner, &named, &reason)),
        };
        let body = encode(at, &line)
            .map_err(|error| self.latch(RecordingStage::Append, io::Error::other(error)))?;
        let (sum, mut bytes) = enclose(&body);
        bytes.push(b'\n');
        let start = inner.written.end;
        let end = start.checked_add(bytes.len() as u64).ok_or_else(|| {
            self.latch(
                RecordingStage::Append,
                io::Error::other("run log byte offset overflow"),
            )
        })?;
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
        if let Err(reason) = admit_transcripts(&transcripts, context.as_deref()) {
            return Err(self.cut(inner, &named, &reason));
        }
        self.store(&mut inner, &bytes, &line)?;
        if let Some(context) = context {
            for row in transcripts {
                context
                    .step_transcript(row, None)
                    .expect("the context admitted its rows");
            }
        }
        inner.written = line.cursor();
        let slices = slices(records, &inner.forest);
        inner.forest.install(stepped.delta);
        let mut born = BTreeMap::new();
        for (agent, state) in stepped.touched {
            if let Some(held) = held.get_mut(&agent) {
                **held = state;
            } else {
                let _ = born.insert(agent, state);
            }
        }
        inner.publish(&slices);
        drop(inner);
        Ok(slices
            .into_iter()
            .map(|slice| {
                let state = born.remove(&slice.agent());
                (slice, state)
            })
            .collect())
    }

    /// A refused line cuts every root it touched, and cancels their work.
    fn cut(
        &self,
        mut inner: MutexGuard<'_, Inner>,
        named: &[AgentId],
        reason: &Refusal,
    ) -> Unavailable {
        let roots: BTreeSet<_> = named
            .iter()
            .filter_map(|&id| inner.forest.get(id).map(|node| node.root))
            .collect();
        let refusal = ExarchFailure::Recording(RecordingFailure::Refused(reason.to_string()));
        let error = ral_core::error::Error::new(Reason::host(&refusal));
        let failure = Arc::new(Failure {
            cause: Cause::Refused(error.into()),
            kind: io::ErrorKind::InvalidData,
        });
        let scopes: Vec<_> = roots
            .iter()
            .copied()
            .filter_map(|root| inner.seal_root(root, failure.clone()))
            .collect();
        drop(inner);
        for scope in scopes {
            scope.cancel(CancelCause::Cancelled);
        }
        for root in roots {
            self.wake_cut(Some(root));
        }
        Unavailable::Ended
    }

    /// Put a sealed line where the run keeps its lines.
    fn store(
        &self,
        inner: &mut Inner,
        bytes: &[u8],
        line: &PhysicalLine,
    ) -> Result<(), Unavailable> {
        #[cfg(test)]
        let partial = inner.fail_after.as_mut().map_or(bytes.len(), |remaining| {
            let limit = bytes.len().min(*remaining);
            *remaining -= limit;
            limit
        });
        #[cfg(not(test))]
        let partial = bytes.len();
        match &mut inner.storage {
            Storage::Unpublished => {
                let dir = self.dir.as_ref().expect("founding has a held directory");
                #[cfg(not(any(test, feature = "test-util")))]
                let publication = dir.publish(RECORD, bytes, Visibility::Private);
                #[cfg(any(test, feature = "test-util"))]
                let publication = ral_core::own::on_publish(
                    || crate::crash::hit(crate::crash::Point::FoundStaged),
                    || crate::crash::hit(crate::crash::Point::FoundPublished),
                    || dir.publish(RECORD, bytes, Visibility::Private),
                );
                let file = publication
                    .map_err(|error| self.latch(RecordingStage::Append, error.into()))?;
                inner.storage = Storage::File(Arc::new(file));
                inner.certified = line.cursor();
                #[cfg(any(test, feature = "test-util"))]
                crate::crash::certified(dir, line.number, line.bytes.end);
                #[cfg(test)]
                let _ = self.sync_count.fetch_add(1, Ordering::Relaxed);
            }
            Storage::File(file) => {
                let mut writer = &**file;
                writer
                    .write_all(&bytes[..partial])
                    .and_then(|()| {
                        if partial == bytes.len() {
                            Ok(())
                        } else {
                            Err(io::Error::new(
                                io::ErrorKind::StorageFull,
                                "injected record write failure",
                            ))
                        }
                    })
                    .map_err(|error| self.latch(RecordingStage::Append, error))?;
            }
            #[cfg(test)]
            Storage::Fileless(lines) => lines.push(line.clone()),
        }
        Ok(())
    }

    /// `agent`'s state as replaying the run's lines gives it.
    #[cfg(test)]
    pub(super) fn replayed(&self, agent: AgentId) -> ControlState {
        let (end, memory) = {
            let inner = self.lock().expect("append lock intact");
            let memory = match &inner.storage {
                Storage::Fileless(lines) => lines.clone(),
                Storage::Unpublished | Storage::File(_) => Vec::new(),
            };
            (inner.written.end, memory)
        };
        let lines = self.dir.as_ref().map_or(memory, |dir| {
            read_lines(
                dir.open(RECORD).expect("the run log opens"),
                &dir.path().join(RECORD),
                Cursor::start(),
                end,
            )
            .expect("the run log reads")
            .map(|line| line.map_err(io::Error::from).expect("a sealed line"))
            .collect()
        });
        let mut forest = Forest::default();
        let mut states = BTreeMap::<AgentId, ControlState>::new();
        for line in &lines {
            let stepped = line
                .line
                .apply(&Pre {
                    number: line.number,
                    stamp: line.at_unix_ms,
                    forest: &forest,
                    states: &states,
                    context: None,
                })
                .expect("the run holds lines that apply");
            forest.install(stepped.delta);
            states.extend(stepped.touched);
        }
        states.remove(&agent).expect("the run births the agent")
    }

    pub(super) fn since(
        &self,
        agent: AgentId,
        after: Option<Cursor>,
        last_agent: u64,
        until: Option<u64>,
    ) -> io::Result<(u64, impl Iterator<Item = ReadStep> + use<>)> {
        let from = after.unwrap_or_else(Cursor::start);
        let inner = self.lock()?;
        self.health()?;
        let through = inner.certified.commit;
        let end = inner.written.end;
        let limit = until.map_or(inner.written.commit, |line| line.min(inner.written.commit));
        #[cfg(test)]
        let memory = match &inner.storage {
            Storage::Fileless(lines) => lines
                .iter()
                .filter(|line| {
                    let c = line.cursor().commit;
                    from.commit < c && c <= limit
                })
                .cloned()
                .map(Ok)
                .collect::<Vec<_>>(),
            Storage::Unpublished | Storage::File(_) => Vec::new(),
        };
        #[cfg(not(test))]
        let memory = std::iter::empty();
        drop(inner);
        let disk = self
            .dir
            .as_ref()
            .filter(|_| from.commit < limit)
            .map(|dir| {
                read_lines(dir.open(RECORD)?, &dir.path().join(RECORD), from, end).map(|lines| {
                    (from.commit..limit)
                        .zip(lines)
                        .map(|(_, r)| r.map_err(io::Error::from))
                })
            })
            .transpose()?;
        let mut prev = last_agent;
        Ok((
            through,
            disk.into_iter().flatten().chain(memory).map(move |line| {
                let line = line?;
                let cursor = line.cursor();
                let slice = (cursor.commit > prev)
                    .then(|| line.slice_for(agent, prev))
                    .flatten();
                if slice.is_some() {
                    prev = cursor.commit;
                }
                Ok((cursor, slice))
            }),
        ))
    }

    pub(super) fn snapshot(&self, agent: AgentId) -> io::Result<Snapshot> {
        let inner = self.lock()?;
        self.health()?;
        let certified = inner.certified;
        if inner
            .forest
            .get(agent)
            .is_none_or(|node| node.last > certified.commit)
        {
            return Err(io::Error::other(
                "this agent's transcript is not synced yet; wait for its next boundary, then retry /export",
            ));
        }
        drop(inner);
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| io::Error::other("no record file is available"))?;
        Ok(Snapshot::bounded(
            dir.open(RECORD)?,
            dir.path().join(RECORD),
            agent,
            certified,
        ))
    }

    #[cfg(test)]
    pub(super) fn sync_count(&self) -> u64 {
        self.sync_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.syncing.lock_strict().expect("sync lock intact").before = Some(Box::new(before));
    }

    #[cfg(test)]
    pub(super) fn assert_synced_through(&self, commit: u64) {
        assert!(self.lock().expect("append lock intact").certified.commit >= commit);
    }

    #[cfg(test)]
    pub(super) fn fail_after(&self, bytes: usize) {
        self.lock().expect("append lock intact").fail_after = Some(bytes);
    }

    #[cfg(test)]
    pub(super) fn poison_append(&self) {
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = self.lock().expect("append lock intact");
                panic!("injected append-lock poison");
            }))
            .is_err()
        );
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
