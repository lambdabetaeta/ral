//! The handle on `sessions/<n>/record.jsonl`: the only writer in the tree for
//! this log. This module alone knows the line format: `read` serves replay
//! and resume, `since` a mirror, [`LocusReader`] the transcript reader.
//!
//! The fleet publisher lives inside the same mutex as the writer ([`Inner`]),
//! so a record can only be published while its append is held: no code path
//! reaches the sender without the writer, and channel order is log order by
//! construction.  The publisher is *attachable* rather than fixed at
//! construction because the log outlives any one bus — a session's log is
//! built before the first frontend and survives every bus a
//! headless run mints.
//!
//! The channel is a fast path, never the record: a record appended with no
//! sink attached, or onto a dead channel, is published nowhere.  A consumer
//! that mirrors the log catches up from the file instead ([`Log::since`]).

use super::{Commit, Cursor, Locus, NonEmpty, Publish, RECORD, Record, Recorded, Sum, Transient};
use crate::app::now_unix_ms;
use crate::failure::{RecordLineFailure, RecordReadFailure, RecordingFailure, RecordingStage};
use ral_core::data::json::JsonRef;
use ral_core::fact::{DecodeFailure, JsonEncodeFailure, JsonSyntaxFailure};
use ral_core::own::OwnDir;
use ral_core::process::{FirstFailure, ScopeNode};
use ral_core::sync::{LockExt as _, Torn};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

mod raw;
use raw::{seal, unseal};

/// Why a complete line yields no commit.
#[derive(Debug)]
enum Unsealed {
    /// Not JSON: damage.
    Syntax(JsonSyntaxFailure),
    /// JSON, but not a `{sum, commit}` line: another writer's.
    Shape(DecodeFailure),
    /// The commit does not hash to its seal, which may not even be a sum: damage.
    Sum { sealed: String, actual: Sum },
    /// Sealed, but its records are not this exarch's: another writer's.
    Records(DecodeFailure),
}

impl Unsealed {
    fn failure(&self) -> RecordLineFailure {
        match self {
            Self::Syntax(cause) => RecordLineFailure::JsonSyntax(cause.clone()),
            Self::Shape(cause) => RecordLineFailure::InvalidEnvelope(cause.clone()),
            Self::Sum { sealed, actual } => RecordLineFailure::SealMismatch {
                sealed: sealed.clone(),
                actual: actual.to_string(),
            },
            Self::Records(cause) => RecordLineFailure::InvalidRecords(cause.clone()),
        }
    }

    /// Whether a torn write could have left the line, rather than another writer.
    fn damaged(&self) -> bool {
        match self {
            Self::Syntax(_) | Self::Sum { .. } => true,
            Self::Shape(_) | Self::Records(_) => false,
        }
    }

    /// The refusal of line `number` of `path`.
    fn at(self, number: u64, path: &Path) -> io::Error {
        io::Error::other(format!(
            "line {number} of {} {self}",
            ral_core::path::shown(path)
        ))
    }
}

/// The predicate of a refusal whose subject is the line.
impl fmt::Display for Unsealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const INTACT: &str = "the lines before it are intact, and nothing from it on can be read.";
        const OLDER: &str = "was this session recorded by an older exarch? Older sessions can be neither resumed nor exported.";
        match self {
            Self::Syntax(error) => write!(
                f,
                "is corrupt: it is not JSON ({}), so the file was damaged or edited after it was written; {INTACT}",
                error.describe()
            ),
            Self::Shape(error) => {
                write!(f, "is not a commit this exarch writes ({error}); {OLDER}")
            }
            Self::Sum { sealed, actual } => write!(
                f,
                "is corrupt: its commit hashes to {actual} but was sealed as {sealed:?}, so the file changed after it was written (edited by hand, or damaged on disk); {INTACT}"
            ),
            Self::Records(error) => {
                write!(
                    f,
                    "holds records this exarch does not read ({error}); {OLDER}"
                )
            }
        }
    }
}

/// A sealed commit's time and records, checked before hydration.
fn records_of(commit: JsonRef<'_, '_>) -> Result<(u64, NonEmpty<Record>), Unsealed> {
    crate::record::json::RawBody::read(commit)
        .and_then(|body| body.validate())
        .map_err(Unsealed::Records)
}

/// The `number`th commit, spanning `bytes`, sealed as `body` by `sum`.
fn commit_of(
    sum: Sum,
    body: JsonRef<'_, '_>,
    number: u64,
    bytes: Range<u64>,
) -> Result<Commit, Unsealed> {
    let (at_unix_ms, records) = records_of(body)?;
    Ok(Commit::new(number, bytes, sum, at_unix_ms, records))
}

/// Each commit's records in order; an unreadable line is one error.
fn flatten(
    commits: impl Iterator<Item = io::Result<Commit>>,
) -> impl Iterator<Item = io::Result<Recorded<Record>>> {
    commits.flat_map(|commit| match commit {
        Ok(commit) => commit
            .into_records()
            .into_iter()
            .map(Ok)
            .collect::<Vec<_>>(),
        Err(error) => vec![Err(error)],
    })
}

/// `records` as the line `append` writes, terminator excluded.
#[cfg(test)]
pub(crate) fn commit_line(records: &[Record]) -> Vec<u8> {
    match NonEmpty::collect(records.iter().cloned()) {
        Some(records) => seal(0, &records).expect("records serialise").1,
        None => raw::sealed_fixture(br#"{"at_unix_ms":0,"records":[]}"#),
    }
}

/// The sum and records of one sealed line, if it is one.
#[cfg(test)]
pub(crate) fn parse_line(line: &[u8]) -> Option<(Sum, Vec<Record>)> {
    let line = unseal(line).ok()?;
    let (_, records) = records_of(line.body()).ok()?;
    Some((line.sum, records.into_iter().collect()))
}

/// The first recording failure, latched for good and cheap to clone.
#[derive(Clone, Debug)]
pub struct Unavailable(Arc<Failure>);

#[derive(Debug)]
enum Failure {
    Recording {
        /// `None` for a fileless test log.
        record: Option<PathBuf>,
        cause: io::Error,
        stage: RecordingStage,
    },
    CellPoisoned(super::AgentId),
}

impl Unavailable {
    pub fn failure(&self) -> RecordingFailure {
        match &*self.0 {
            Failure::Recording {
                record,
                cause,
                stage,
            } => RecordingFailure::Recording {
                record: record.as_ref().map(ral_core::path::shown),
                stage: *stage,
                cause: ral_core::io::failure(cause),
            },
            Failure::CellPoisoned(agent) => RecordingFailure::CellPoisoned(agent.get().into()),
        }
    }

    pub fn kind(&self) -> io::ErrorKind {
        match &*self.0 {
            Failure::Recording { cause, .. } => cause.kind(),
            Failure::CellPoisoned(_) => io::ErrorKind::Other,
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (record, cause, stage) = match &*self.0 {
            Failure::Recording {
                record,
                cause,
                stage,
            } => (record, cause, stage),
            Failure::CellPoisoned(agent) => {
                return write!(
                    f,
                    "a thread panicked inside agent {agent}'s transaction, so its state may no longer match its log; it has ended, and resuming the run rebuilds its state from the log"
                );
            }
        };
        match (stage, record) {
            (RecordingStage::Append, Some(path)) => {
                write!(f, "recording to {} failed", ral_core::path::shown(path))
            }
            (RecordingStage::Append, None) => f.write_str("recording failed"),
            (RecordingStage::Sync, Some(path)) => {
                write!(f, "syncing {} to disk failed", ral_core::path::shown(path))
            }
            (RecordingStage::Sync, None) => f.write_str("syncing to disk failed"),
            (RecordingStage::ReadEvidence, Some(path)) => write!(
                f,
                "reading interrupted-call evidence from {} failed",
                ral_core::path::shown(path)
            ),
            (RecordingStage::ReadEvidence, None) => {
                f.write_str("reading interrupted-call evidence failed")
            }
        }?;
        if *stage == RecordingStage::ReadEvidence {
            write!(
                f,
                ": {cause}; this session has ended without recording a repair. Fix the evidence read failure before resuming."
            )
        } else {
            write!(
                f,
                ": {cause}; this session has ended, since it can record nothing more. Its record keeps everything before the failure, so the run can be resumed once the cause is fixed."
            )
        }
    }
}

impl std::error::Error for Unavailable {}

impl From<Unavailable> for io::Error {
    fn from(failure: Unavailable) -> Self {
        Self::new(failure.kind(), failure)
    }
}

/// `inner` takes its lock with poison kept
/// ([`lock_strict`](ral_core::sync::LockExt::lock_strict)) on purpose: the
/// commit count and `pos` are the file's own position, restated in memory,
/// and [`Self::append`] advances them only after the bytes are written. A panic
/// between the write and the restatement leaves every later `Locus` naming a
/// byte range that is not the record it claims, and replay reads the wrong
/// bytes. A poisoned log must stay poisoned.
pub(crate) struct Log {
    inner: Mutex<Inner>,
    syncing: Mutex<Syncing>,
    #[cfg(test)]
    sync_count: AtomicU64,
    /// The writer's first failure: it ends the home bound to it.
    failure: FirstFailure<Unavailable>,
    /// The record file, as messages name it.
    record: Option<PathBuf>,
}

/// The session directory a log is kept in, and the writer on its record file.
struct Writer {
    dir: OwnDir,
    file: Arc<File>,
    #[cfg(test)]
    fail_after: Option<usize>,
}

impl Writer {
    /// The record file, as messages name it.
    fn name(&self) -> PathBuf {
        self.dir.path().join(RECORD)
    }

    #[cfg_attr(
        not(test),
        expect(
            clippy::needless_pass_by_ref_mut,
            reason = "test fault injection counts remaining bytes"
        )
    )]
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if let Some(remaining) = self.fail_after.as_mut() {
            let written = line.len().min(*remaining);
            (&*self.file).write_all(&line[..written])?;
            *remaining -= written;
            return if written < line.len() {
                Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "injected record write failure",
                ))
            } else {
                Ok(())
            };
        }
        (&*self.file).write_all(line)
    }
}

#[derive(Default)]
struct Syncing {
    #[cfg(test)]
    before: Option<Box<dyn FnOnce() -> io::Result<()> + Send>>,
}

struct Inner {
    /// The log's directory and its writer.  `None` for the store-less log
    /// tests build: facts still stamp and publish, they just have no durable
    /// form.
    writer: Option<Writer>,
    sink: Option<Box<dyn Publish>>,
    /// The number of the last commit on file.
    commits: u64,
    /// The committed prefix's end, excluding any failed write's tail.
    pos: u64,
    /// The last commit covered by a successful sync on this open writer.
    synced: u64,
}

impl Log {
    /// Start a fresh record log in `dir`, removing any prior file.
    ///
    /// # Errors
    /// Returns `Err` if the file cannot be removed or created.
    pub(crate) fn create(dir: &OwnDir) -> io::Result<Self> {
        dir.remove(RECORD)?;
        let log = Self::writing(dir, 0, 0)?;
        dir.sync()?;
        Ok(log)
    }

    /// Reopen `dir`'s record for append — resume — seeding the commit count
    /// and cursor from the lines already on disk, one commit each, so a resumed session's
    /// loci continue the file's own numbering.  Creates the file when there is
    /// none.
    ///
    /// The seeding scan streams: a resume counts the file's lines without ever
    /// holding the file.
    ///
    /// # Errors
    /// Returns `Err` if the file cannot be read or reopened, or ends in a torn
    /// line ([`Self::complete_len`]), which the caller quarantines first.
    pub(crate) fn append_to(dir: &OwnDir) -> io::Result<Self> {
        let (commits, pos) = match dir.open(RECORD) {
            Ok(file) => Self::extent(file, &dir.path().join(RECORD))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => (0, 0),
            Err(error) => return Err(error.into()),
        };
        Self::writing(dir, commits, pos)
    }

    /// The number of commits on `file`, named `name` in messages, and its
    /// length, refused unless it ends at a whole commit.
    fn extent(mut file: File, name: &Path) -> io::Result<(u64, u64)> {
        let len = file.metadata()?.len();
        let complete = Self::complete_within(&mut file, len)?;
        if complete < len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "cannot append to {}: bytes {complete}..{len} are a torn tail (from the first unterminated, non-JSON or sum-failing line); a commit appended after it would leave it damaged mid-log, so it must be quarantined first, as resuming the session does",
                    ral_core::path::shown(name)
                ),
            ));
        }
        let _ = file.seek(SeekFrom::Start(0))?;
        // Only the `len` bytes measured above, so the count and length agree.
        let mut lines = BufReader::new(file.take(len));
        let mut commits = 0;
        while lines.skip_until(b'\n')? > 0 {
            commits += 1;
        }
        Ok((commits, len))
    }

    /// A log over `dir`'s record opened for append, from `commits` and `pos`.
    fn writing(dir: &OwnDir, commits: u64, pos: u64) -> io::Result<Self> {
        let writer = Writer {
            dir: dir.clone(),
            file: Arc::new(dir.append(RECORD)?),
            #[cfg(test)]
            fail_after: None,
        };
        Ok(Self::over(Some(writer), commits, pos))
    }

    /// A log with no file, for tests: it still stamps and publishes.
    #[cfg(test)]
    pub(crate) fn none() -> Self {
        Self::over(None, 0, 0)
    }

    fn over(writer: Option<Writer>, commits: u64, pos: u64) -> Self {
        Self {
            record: writer.as_ref().map(Writer::name),
            inner: Mutex::new(Inner {
                writer,
                sink: None,
                commits,
                pos,
                synced: 0,
            }),
            syncing: Mutex::default(),
            #[cfg(test)]
            sync_count: AtomicU64::new(0),
            failure: FirstFailure::default(),
        }
    }

    /// Point this log's publisher at a fleet channel.  Called wherever a
    /// session's seam meets a run's bus (attend, deliberate, a direct
    /// `Agent::ral`); re-attaching over a dead channel is the
    /// ordinary way a headless session's next exchange comes back on air.
    pub(super) fn attach(&self, sink: Box<dyn Publish>) {
        if let Ok(mut inner) = self.inner.lock_strict() {
            let through = inner.synced;
            inner.sink.insert(sink).synced(through);
        }
    }

    /// Where `after` stands, the synced commit watermark, and the commits past
    /// it.  The lock fixes only the log's extent and a handle on its file:
    /// whatever lands later reaches the channel, so a consumer that reads this
    /// and then drains misses nothing.
    ///
    /// # Errors
    /// The lock is poisoned or the file will not open; a line that will not
    /// parse arrives as an `Err` item.
    pub(super) fn since(
        &self,
        after: Option<Cursor>,
    ) -> io::Result<(
        Cursor,
        u64,
        impl Iterator<Item = io::Result<Commit>> + use<>,
    )> {
        let inner = self.inner.lock_strict()?;
        let from = after.unwrap_or_else(Cursor::start);
        let source = inner
            .writer
            .as_ref()
            .map(|writer| Ok::<_, io::Error>((writer.name(), writer.dir.open(RECORD)?)))
            .transpose()?;
        let until = inner.pos;
        let synced = inner.synced;
        drop(inner);
        Ok((
            from,
            synced,
            Self::commits(source, from.commit, from.end, until)?,
        ))
    }

    pub(super) fn snapshot(&self) -> io::Result<Snapshot> {
        self.check_available()?;
        let inner = self.inner.lock_strict()?;
        self.check_available()?;
        if inner.synced < inner.commits {
            return Err(io::Error::other(
                "the transcript is not synced yet; wait for the agent's next boundary, then retry /export",
            ));
        }
        let writer = inner
            .writer
            .as_ref()
            .ok_or_else(|| io::Error::other("no recorded transcript is available"))?;
        let snapshot = Snapshot {
            file: writer.dir.open(RECORD)?,
            name: writer.name(),
            until: inner.pos,
        };
        drop(inner);
        snapshot.validate(None)?;
        Ok(snapshot)
    }

    /// Latch `cause` unless a failure stands, ending the bound home.
    pub(super) fn fail(&self, stage: RecordingStage, cause: io::Error) -> Unavailable {
        self.failure.latch(Unavailable(Arc::new(Failure::Recording {
            record: self.record.clone(),
            cause,
            stage,
        })))
    }

    fn append_failed(&self, cause: io::Error) -> Unavailable {
        self.fail(RecordingStage::Append, cause)
    }

    pub(super) fn cell_poisoned(&self, agent: super::AgentId) -> Unavailable {
        self.failure
            .latch(Unavailable(Arc::new(Failure::CellPoisoned(agent))))
    }

    /// End `home` when this writer fails, at once if it has.
    pub(super) fn bind(&self, home: ScopeNode) {
        self.failure.bind(home);
    }

    /// Observe without the append lock, latching poison when first met.
    pub(super) fn check_available(&self) -> Result<(), Unavailable> {
        if self.inner.is_poisoned() {
            return Err(self.append_failed(Torn.into()));
        }
        self.failure.cause().map_or(Ok(()), Err)
    }

    #[cfg(test)]
    pub(super) fn fail_after(&self, bytes: usize) {
        let mut inner = self.inner.lock_strict().expect("the append lock is intact");
        inner
            .writer
            .as_mut()
            .expect("fault injection needs a file-backed log")
            .fail_after = Some(bytes);
    }

    #[cfg(test)]
    pub(super) fn poison_append(&self) {
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = self.inner.lock_strict().expect("the append lock is intact");
                panic!("injected append-lock poison");
            }))
            .is_err()
        );
    }

    pub(super) fn is_synced(&self) -> bool {
        self.inner
            .lock_strict()
            .is_ok_and(|inner| inner.synced == inner.commits)
    }

    /// Sync a noted prefix without holding the append lock during disk IO.
    pub(super) fn sync(&self) -> Result<(), Unavailable> {
        #[cfg(test)]
        let _ = self.sync_count.fetch_add(1, Ordering::Relaxed);
        self.check_available()?;
        let (through, file) = {
            let inner = self
                .inner
                .lock_strict()
                .map_err(|torn| self.append_failed(torn.into()))?;
            if inner.commits == inner.synced {
                return self.check_available();
            }
            (
                inner.commits,
                inner.writer.as_ref().map(|writer| Arc::clone(&writer.file)),
            )
        };
        #[cfg_attr(not(test), expect(unused_mut, reason = "test sync hook is consumed"))]
        let mut syncing = self
            .syncing
            .lock_strict()
            .map_err(|torn| self.sync_failed(torn.into()))?;
        self.check_available()?;
        {
            let inner = self
                .inner
                .lock_strict()
                .map_err(|torn| self.append_failed(torn.into()))?;
            if inner.synced >= through {
                return self.check_available();
            }
        }
        #[cfg(test)]
        if let Some(before) = syncing.before.take() {
            before().map_err(|error| self.sync_failed(error))?;
        }
        if let Some(file) = file {
            file.sync_data().map_err(|error| self.sync_failed(error))?;
        }
        let mut inner = self
            .inner
            .lock_strict()
            .map_err(|torn| self.append_failed(torn.into()))?;
        self.check_available()?;
        inner.synced = inner.synced.max(through);
        if let Some(sink) = &inner.sink {
            sink.synced(inner.synced);
        }
        drop(inner);
        drop(syncing);
        Ok(())
    }

    fn sync_failed(&self, cause: io::Error) -> Unavailable {
        self.fail(RecordingStage::Sync, cause)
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
        assert!(self.inner.lock_strict().expect("append lock intact").synced >= commit);
    }

    /// Append one sealed line, then publish its records under the lock.
    pub(super) fn append(&self, records: NonEmpty<Record>) -> Result<Commit, Unavailable> {
        let mut inner = self
            .inner
            .lock_strict()
            .map_err(|torn| self.append_failed(torn.into()))?;
        if let Some(failure) = self.failure.cause() {
            return Err(failure);
        }
        let at_unix_ms = now_unix_ms();
        let (sum, mut line) = seal(at_unix_ms, &records)
            .map_err(|error| self.append_failed(io::Error::other(error)))?;
        line.push(b'\n');
        let start = inner.pos;
        if let Some(writer) = inner.writer.as_mut() {
            writer
                .append(&line)
                .map_err(|error| self.append_failed(error))?;
        }
        inner.pos = start + line.len() as u64;
        inner.commits += 1;
        let commit = Commit::new(inner.commits, start..inner.pos, sum, at_unix_ms, records);
        if let Some(sink) = &inner.sink {
            sink.commit(commit.clone());
        }
        drop(inner);
        Ok(commit)
    }

    /// Publish a transient that never touches the file, through the same
    /// mutex as [`Self::append`] so it interleaves with facts in one order.
    pub(super) fn publish_transient(&self, t: Transient) {
        let Ok(inner) = self.inner.lock_strict() else {
            return;
        };
        if let Some(sink) = &inner.sink {
            sink.transient(t);
        }
    }

    /// The prefix before the first damaged line; every later byte is torn.
    pub(super) fn complete_len(file: &mut File) -> io::Result<u64> {
        let len = file.metadata()?.len();
        Self::complete_within(file, len)
    }

    fn complete_within(file: &mut File, len: u64) -> io::Result<u64> {
        let _ = file.seek(SeekFrom::Start(0))?;
        let mut reader = BufReader::new(file.take(len));
        let mut pos = 0;
        let mut line = Vec::new();
        loop {
            line.clear();
            let count = reader.read_until(b'\n', &mut line)?;
            if count == 0 || line.last() != Some(&b'\n') {
                return Ok(pos);
            }
            if matches!(unseal(&line[..line.len() - 1]), Err(fault) if fault.damaged()) {
                return Ok(pos);
            }
            pos += count as u64;
        }
    }

    /// Stream every record of `file`, named `name` in messages, back, in file
    /// order, each located by the `Seq` and byte range it occupies — what
    /// [`super::replay()`] folds.  A torn tail ([`Self::complete_len`]) is
    /// never parsed.
    ///
    /// One line is in memory at a time, so replaying a session costs the size
    /// of its fold's memo and never the size of its log.
    ///
    /// # Errors
    /// Returns `Err` if the file cannot be measured; a line that fails to
    /// parse arrives as an `Err` item, leaving the fold to refuse the session.
    pub(super) fn read(
        mut file: File,
        name: &Path,
    ) -> io::Result<impl Iterator<Item = io::Result<Recorded<Record>>> + use<>> {
        let until = Self::complete_len(&mut file)?;
        Ok(flatten(Self::commits(
            Some((name.to_path_buf(), file)),
            0,
            0,
            until,
        )?))
    }

    /// The commits after `number`, from byte `pos` up to `until`; none without
    /// a file.
    fn commits(
        source: Option<(PathBuf, File)>,
        mut number: u64,
        mut pos: u64,
        until: u64,
    ) -> io::Result<impl Iterator<Item = io::Result<Commit>> + use<>> {
        let mut source = source
            .map(|(path, mut file)| {
                let _at = file.seek(SeekFrom::Start(pos))?;
                Ok::<_, io::Error>((path, BufReader::new(file.take(until.saturating_sub(pos)))))
            })
            .transpose()?;
        Ok(std::iter::from_fn(move || {
            let (path, reader) = source.as_mut()?;
            if pos >= until {
                return None;
            }
            number += 1;
            let mut line = Vec::new();
            let result = reader.read_until(b'\n', &mut line).and_then(|count| {
                let start = pos;
                pos += count as u64;
                if line.pop() != Some(b'\n') {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!(
                            "{} ended at byte {pos} without the newline for commit {number}; expected a complete prefix through byte {until}",
                            ral_core::path::shown(path)
                        ),
                    ));
                }
                unseal(&line)
                    .and_then(|line| commit_of(line.sum, line.body(), number, start..pos))
                    .map_err(|fault| fault.at(number, path))
            });
            if result.is_err() {
                pos = until;
            }
            Some(result)
        }))
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_INACTIVE_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A validated, fixed prefix; rendering never remeasures EOF.
pub(crate) struct Snapshot {
    file: File,
    name: PathBuf,
    until: u64,
}

impl Snapshot {
    pub(crate) fn inactive(mut file: File, name: &Path, id: super::AgentId) -> io::Result<Self> {
        let until = Log::complete_len(&mut file)?;
        let snapshot = Self {
            file,
            name: name.to_path_buf(),
            until,
        };
        snapshot.validate(Some(id))?;
        snapshot.sync_source().map_err(|error| {
            io::Error::new(error.kind(), format!(
                "cannot establish durability for {}: syncing the source failed: {error}; inactive export requires read/write permission and filesystem sync support",
                ral_core::path::shown(name),
            ))
        })?;
        Ok(snapshot)
    }

    fn sync_source(&self) -> io::Result<()> {
        #[cfg(test)]
        if FAIL_INACTIVE_SYNC.with(|fail| fail.replace(false)) {
            return Err(io::Error::other("injected inactive source sync failure"));
        }
        self.file.sync_data()
    }

    #[cfg(test)]
    pub(crate) fn fail_next_sync() {
        FAIL_INACTIVE_SYNC.with(|fail| fail.set(true));
    }

    pub(crate) fn records(
        &self,
    ) -> io::Result<impl Iterator<Item = io::Result<Recorded<Record>>> + use<>> {
        Ok(flatten(Log::commits(
            Some((self.name.clone(), self.file.try_clone()?)),
            0,
            0,
            self.until,
        )?))
    }

    fn validate(&self, id: Option<super::AgentId>) -> io::Result<()> {
        use super::{Blocks, Control, Replay};
        let mut records = self.records()?;
        let head = records.next().transpose()?.ok_or_else(|| {
            io::Error::other(
                "no complete session head was found; the record is empty, damaged or truncated",
            )
        })?;
        let Record::Control(Control::SessionStarted(started)) = head.value() else {
            return Err(io::Error::other(
                "the record does not start with a session head",
            ));
        };
        if id.is_some_and(|id| id != started.session_id) {
            return Err(io::Error::other(
                "the session head's session_id does not match its held sessions/<id> directory",
            ));
        }
        let mut replay = Replay::open(&head).map_err(io::Error::other)?;
        let mut blocks = Blocks::default();
        let _delta = blocks.try_step(&head).map_err(io::Error::other)?;
        for record in records {
            let record = record?;
            replay.step(&record).map_err(io::Error::other)?;
            let _delta = blocks.try_step(&record).map_err(io::Error::other)?;
        }
        Ok(())
    }
}

/// Records read back by [`Locus`] from one log file, each line read once while
/// consecutive loci lie on it. Messages name the line; the caller names the
/// file.
pub(super) struct LocusReader {
    file: File,
    /// The line last read.
    line: Option<Commit>,
}

impl LocusReader {
    pub(super) fn new(file: File) -> Self {
        Self { file, line: None }
    }

    /// The record `locus` names: refused unless its range still holds the
    /// line its sum sealed.
    pub(super) fn record(&mut self, locus: &Locus) -> Result<&Recorded<Record>, RecordReadFailure> {
        let line = match self.line.take() {
            Some(line) if line.holds(locus) => line,
            _ => self.line_at(locus)?,
        };
        let (number, index) = (locus.seq().commit(), locus.seq().index());
        self.line
            .insert(line)
            .records()
            .iter()
            .nth(index)
            .ok_or_else(|| RecordReadFailure::MissingLocusRecord {
                commit: number.into(),
                index: index.into(),
            })
    }

    /// The line `locus` lies on, read, sum-checked and only then parsed.
    pub(super) fn line_at(&mut self, locus: &Locus) -> Result<Commit, RecordReadFailure> {
        let (number, bytes) = (locus.seq().commit(), locus.bytes());
        let _ = self
            .file
            .seek(SeekFrom::Start(bytes.start))
            .map_err(|error| RecordReadFailure::Io(ral_core::io::failure(&error)))?;
        let mut buf = Vec::new();
        let _ = Read::by_ref(&mut self.file)
            .take(bytes.end.saturating_sub(bytes.start))
            .read_to_end(&mut buf)
            .map_err(|error| RecordReadFailure::Io(ral_core::io::failure(&error)))?;
        match buf.strip_suffix(b"\n").map(unseal) {
            Some(Ok(line)) if line.sum == locus.sum() => {
                commit_of(line.sum, line.body(), number, bytes).map_err(|fault| {
                    RecordReadFailure::Line {
                        commit: number.into(),
                        cause: fault.failure(),
                    }
                })
            }
            _ => Err(RecordReadFailure::LocusSealMismatch(number.into())),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
