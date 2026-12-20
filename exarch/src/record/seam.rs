//! The emit seam: [`Emitter::emit`] is a commit of one record.
//! [`Log`] appends and publishes under one lock, so the channel a printer
//! drains can never run ahead of the file a resume replays.
//!
//! At launch the fleet announces birth and installs the log's sink under
//! that same lock. Publication never waits for a consumer; a consumer that
//! falls behind catches up from the sequenced log.

use super::log::Log;
use super::{
    Commit, Control, ControlState, Cursor, NonEmpty, Publish, Record, Recorded, Started, Transient,
    Unavailable,
};
use crate::failure::RecordingStage;
use ral_core::own::OwnDir;
use ral_core::process::ScopeNode;
use std::fmt;
use std::io;
use std::sync::Arc;

/// A cheap, cloneable handle onto one session's record log — the handle a
/// worker stamps its facts through.
#[derive(Clone)]
pub struct Emitter {
    log: Arc<Log>,
}

impl fmt::Debug for Emitter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Emitter").finish_non_exhaustive()
    }
}

/// A handle on one session's log that can catch up but never append.
#[derive(Clone)]
pub struct Reader {
    log: Arc<Log>,
}

impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader").finish_non_exhaustive()
    }
}

impl Reader {
    pub(crate) fn snapshot(&self) -> io::Result<super::Snapshot> {
        self.log.snapshot()
    }

    /// Catch-up: where `after` stands, the synced commit watermark, and later commits.
    /// See [`super::log::Log::since`].
    ///
    /// # Errors
    /// The log will not open; a commit that cannot be read is an `Err` item.
    pub(crate) fn since(
        &self,
        after: Option<Cursor>,
    ) -> io::Result<(
        Cursor,
        u64,
        impl Iterator<Item = io::Result<Commit>> + use<>,
    )> {
        self.log.since(after)
    }
}

impl Emitter {
    /// Start a fresh record log in the session directory `dir`.
    ///
    /// # Errors
    /// Returns `Err` if the log file cannot be created.
    pub fn create(dir: &OwnDir) -> io::Result<Self> {
        Ok(Self {
            log: Arc::new(Log::create(dir)?),
        })
    }

    /// Reopen the record in `dir` for append — resume — with stamps continuing
    /// the file's own numbering.  The caller quarantines any torn tail first.
    ///
    /// # Errors
    /// Returns `Err` if the file cannot be read or reopened, or its tail is torn
    /// rather than a whole commit.
    pub fn append_to(dir: &OwnDir) -> io::Result<Self> {
        Ok(Self {
            log: Arc::new(Log::append_to(dir)?),
        })
    }

    /// A recorder that publishes nowhere, for tests: it still stamps facts and
    /// hands them to an attached bus, but keeps no store. Not a session mode —
    /// every real session has a `record.jsonl`.
    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            log: Arc::new(Log::none()),
        }
    }

    /// Announce birth, install its sink and publish the watermark under the
    /// append lock. On poison, announce birth without installing a sink.
    /// The constructor must only enqueue birth and return the sink.
    ///
    /// # Panics
    /// The log already has a sink.
    pub(crate) fn attach_with(&self, birth: impl FnOnce() -> Box<dyn Publish>) {
        self.log.attach_with(birth);
    }

    #[cfg(test)]
    pub(crate) fn attach(&self, sink: Box<dyn Publish>) {
        self.log.attach(sink);
    }

    /// A read-only handle on this session's log.
    pub(crate) fn reader(&self) -> Reader {
        Reader {
            log: Arc::clone(&self.log),
        }
    }

    /// Observe without the append lock; a poisoned lock is latched here.
    ///
    /// # Errors
    /// Returns the writer's first failure.
    pub fn check_available(&self) -> Result<(), Unavailable> {
        self.log.check_available()
    }

    /// Latch an evidence read failure and end the bound home.
    pub(crate) fn fail(&self, cause: io::Error) -> Unavailable {
        self.log
            .fail(RecordingStage::InterruptedCallEvidenceRead, cause)
    }

    pub(crate) fn is_synced(&self) -> bool {
        self.log.is_synced()
    }

    /// Persist every commit preceding this call, or end the bound home.
    pub(crate) fn sync(&self) -> Result<(), Unavailable> {
        self.log.sync()
    }

    /// Logical sync calls, including clean returns.
    #[cfg(test)]
    pub(crate) fn sync_count(&self) -> u64 {
        self.log.sync_count()
    }

    #[cfg(test)]
    pub(crate) fn assert_synced_through(&self, commit: u64) {
        self.log.assert_synced_through(commit);
    }

    #[cfg(test)]
    pub(crate) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.log.before_sync(before);
    }

    /// End `home` when this writer fails, at once if it has.
    pub(crate) fn bind(&self, home: ScopeNode) {
        self.log.bind(home);
    }

    /// Fail after writing `bytes` more bytes to this writer's real file.
    #[cfg(test)]
    pub(crate) fn fail_after(&self, bytes: usize) {
        self.log.fail_after(bytes);
    }

    /// Panic while holding the actual append lock, without changing its state.
    #[cfg(test)]
    pub(crate) fn poison_append(&self) {
        self.log.poison_append();
    }

    /// Append `records` as one commit and publish it under one lock:
    /// the log holds all of them or none.
    ///
    /// # Errors
    /// Propagates a failed append, which latches the writer.
    /// # Panics
    /// A hand-built `Record::Control` must go through `commit_to` or `begin`.
    pub fn commit(&self, records: NonEmpty<Record>) -> Result<Commit, Unavailable> {
        assert!(
            !records.iter().any(Record::is_control),
            "Control records must go through commit_to or begin"
        );
        self.log.append(records)
    }

    /// Append before stepping: a failed append leaves the control state unchanged.
    /// # Errors
    /// The append failed and latched the writer.
    /// # Panics
    /// `tail` carries a `Control`, or a fold refuses a live record.
    pub(crate) fn commit_to(
        &self,
        state: &mut ControlState,
        line: NonEmpty<Control>,
        tail: Vec<Record>,
    ) -> Result<Commit, Unavailable> {
        let commit = self.append_control(line, tail)?;
        step_live(state, commit.records());
        Ok(commit)
    }

    /// Append the head and return its control state and commit.
    /// # Errors
    /// The append failed and latched the writer.
    /// # Panics
    /// `tail` carries a `Control`, or a fold refuses a live record.
    pub(crate) fn begin(
        &self,
        started: Started,
        rest: Vec<Control>,
        tail: Vec<Record>,
    ) -> Result<(ControlState, Commit), Unavailable> {
        let commit = self.append_control(
            NonEmpty {
                first: Control::SessionStarted(started),
                rest,
            },
            tail,
        )?;
        let records = commit.records();
        let mut state = ControlState::open(&records.first)
            .unwrap_or_else(|refusal| panic!("control fold refused a live opening: {refusal}"));
        step_live(&mut state, &records.rest);
        Ok((state, commit))
    }

    fn append_control(
        &self,
        line: NonEmpty<Control>,
        tail: Vec<Record>,
    ) -> Result<Commit, Unavailable> {
        assert!(
            !tail.iter().any(Record::is_control),
            "the tail must contain no Control records"
        );
        self.log.append(NonEmpty {
            first: Record::Control(line.first),
            rest: line
                .rest
                .into_iter()
                .map(Record::Control)
                .chain(tail)
                .collect(),
        })
    }

    /// End the bound home when its cell can no longer be trusted.
    pub(crate) fn cell_poisoned(&self, agent: super::AgentId) -> Unavailable {
        self.log.cell_poisoned(agent)
    }

    /// [`Self::commit`] of one record.
    ///
    /// # Errors
    /// Propagates a failed append, which latches the writer.
    pub fn emit(&self, record: impl Into<Record>) -> Result<Recorded<Record>, Unavailable> {
        Ok(self
            .commit(NonEmpty::one(record.into()))?
            .into_records()
            .first)
    }

    /// [`Self::emit`] where a failure needs no answer here: it has latched the
    /// writer and ended the home bound to it, whose owner announces it once.
    pub fn emit_or_end(&self, record: impl Into<Record>) {
        drop(self.emit(record));
    }

    /// Publish a transient — a delta, the open thinking line, chrome — with no
    /// durable form and no sequence number of its own.
    pub fn transient(&self, t: Transient) {
        self.log.publish_transient(t);
    }
}

fn step_live<'a>(
    state: &mut ControlState,
    records: impl IntoIterator<Item = &'a Recorded<Record>>,
) {
    for record in records {
        state
            .step(record)
            .unwrap_or_else(|refusal| panic!("control fold refused a live record: {refusal}"));
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
