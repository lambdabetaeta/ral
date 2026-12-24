//! Handles on the run writer, fixed to an agent where appropriate.

use super::run::Run;
use crate::failure::RecordingStage;
#[cfg(test)]
use crate::record::Cursor;
use crate::record::context::Context;
use crate::record::{
    AgentId, Authored, Commit, Failure, LocalControl, LocalRow, NonEmpty, Presentation, Record,
    Recorded, Transient, Unavailable,
};
#[cfg(test)]
use ral_core::process::{ScopeNode, SessionScope};
use std::{io, sync::Arc};
#[cfg(test)]
use {
    super::emitter::FleetBus,
    crate::record::{Decision, Selected, Started},
    ral_core::own::{OwnDir, TestDir},
};

/// `line`, then `tail`, as one line's rows.
pub(super) fn rows_of(
    line: NonEmpty<LocalControl>,
    tail: impl IntoIterator<Item = Authored>,
) -> NonEmpty<LocalRow> {
    NonEmpty {
        first: LocalRow::Control(line.first),
        rest: line
            .rest
            .into_iter()
            .map(LocalRow::Control)
            .chain(tail.into_iter().map(LocalRow::Authored))
            .collect(),
    }
}

/// An agent's attachment to the feed.
#[derive(Debug, Clone)]
pub struct Born {
    pub name: String,
    /// `None` for a root, which opens a session of its own.
    pub parent: Option<AgentId>,
}

#[cfg(test)]
pub(crate) use testkit::{commits, commits_after};

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod testkit {
    use super::{AgentId, Born, Commit, Cursor, Emitter};
    use crate::record::Ledger;
    use std::io::Read as _;

    impl Born {
        pub(crate) fn for_test(name: &str, parent: Option<AgentId>) -> Self {
            Self {
                name: name.into(),
                parent,
            }
        }
    }

    /// Every commit of `emit`.
    pub(crate) fn commits(emit: &Emitter) -> Vec<Commit> {
        commits_after(emit, None)
    }

    /// The commits of `emit` past `after`.
    pub(crate) fn commits_after(emit: &Emitter, after: Option<Cursor>) -> Vec<Commit> {
        let after = after.map_or(0, |cursor| cursor.commit);
        let mut log = Vec::new();
        emit.run().record().unwrap().read_to_end(&mut log).unwrap();
        let mut ledger = Ledger::new();
        log.split_inclusive(|&byte| byte == b'\n')
            .filter(|line| line.ends_with(b"\n"))
            .flat_map(|line| ledger.read(line).unwrap())
            .filter(|commit| commit.agent() == emit.id() && commit.number() > after)
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct Emitter {
    run: Arc<Run>,
    agent: AgentId,
}

impl Emitter {
    pub(super) fn new(run: Arc<Run>, agent: AgentId) -> Self {
        Self { run, agent }
    }

    pub(crate) fn run(&self) -> &Arc<Run> {
        &self.run
    }

    pub(crate) fn id(&self) -> AgentId {
        self.agent
    }

    pub(crate) fn attach(&self) -> Result<(), Unavailable> {
        self.run.attach(self.agent)
    }

    /// Check the writer alone. A closed agent can still certify its final line.
    ///
    /// # Errors
    /// Returns the latched writer failure, if any.
    pub fn check_available(&self) -> Result<(), Unavailable> {
        self.run.health()
    }

    pub(crate) fn admit(&self) -> Result<(), Unavailable> {
        self.with_admission(|| ())
    }

    pub(crate) fn with_admission<T>(&self, admit: impl FnOnce() -> T) -> Result<T, Unavailable> {
        self.run.with_admission(self.agent, admit)
    }

    #[cfg(test)]
    pub(crate) fn closed_at(&self) -> Option<u64> {
        self.run.closed_at(self.agent)
    }

    pub(crate) fn fault(&self) -> Option<Arc<Failure>> {
        self.run.fault(self.agent)
    }

    pub(crate) fn fail(&self, cause: io::Error) -> Unavailable {
        self.run
            .fail(RecordingStage::InterruptedCallEvidenceRead, cause)
    }

    #[cfg(test)]
    pub(crate) fn is_synced(&self) -> bool {
        self.run.is_synced(self.agent)
    }

    /// Return once this agent's latest line is durable.
    pub(crate) fn certify(&self) -> Result<(), Unavailable> {
        self.run.certify(self.run.last(self.agent)?)
    }

    fn append(
        &self,
        rows: NonEmpty<LocalRow>,
        context: Option<&mut Context>,
    ) -> Result<Commit, Unavailable> {
        self.run.lock()?.local(self.agent, rows, context, None)
    }

    /// Append transcript and presentation rows as one line; `context` admits
    /// and folds the transcript rows.
    ///
    /// # Errors
    /// The writer failed, the agent ended, or the log refused the line.
    pub(crate) fn transcribe(
        &self,
        rows: NonEmpty<Authored>,
        context: &mut Context,
    ) -> Result<Commit, Unavailable> {
        self.append(rows.map(LocalRow::Authored), Some(context))
    }

    /// Append rows that need no context witness.
    ///
    /// # Errors
    /// As for [`Self::transcribe`].
    pub fn commit(&self, rows: NonEmpty<Presentation>) -> Result<Commit, Unavailable> {
        self.append(rows.map(|row| LocalRow::Authored(row.into())), None)
    }

    /// Append one presentation or evidence row.
    ///
    /// # Errors
    /// As for [`Self::commit`].
    pub fn emit(&self, row: impl Into<Presentation>) -> Result<Recorded<Record>, Unavailable> {
        Ok(self.commit(NonEmpty::one(row.into()))?.into_records().first)
    }

    pub fn emit_or_end(&self, row: impl Into<Presentation>) {
        drop(self.emit(row));
    }

    pub fn transient(&self, t: Transient) {
        self.run.transient(self.agent, t);
    }

    /// The root of a new run, and the run's directory.
    ///
    /// # Panics
    /// Panics if the run cannot be founded.
    #[cfg(test)]
    pub fn for_test() -> (TestDir, Self) {
        let dir = OwnDir::for_test("emitter").expect("a test directory");
        let founding = Decision::Found {
            started: Started {
                name: "test".into(),
                selected: Selected::for_test("test"),
                grants: ral_core::protocol::RecordedGrants::default(),
                began: None,
            },
            resumable: false,
            place: None,
            system: String::new(),
        };
        let (run, _) = Run::found(
            &dir,
            &SessionScope::default(),
            FleetBus::session().0,
            founding,
        )
        .expect("a founding line");
        (dir, run.emitter(AgentId::new(0)))
    }

    /// [`Self::attach`], for an agent no mailbox owns: seat it under `home` first.
    #[cfg(test)]
    pub(crate) fn attach_for_test(
        &self,
        name: &str,
        parent: Option<AgentId>,
        home: &ScopeNode,
    ) -> Result<(), Unavailable> {
        self.run.seat_for_test(self.agent, name, parent, home);
        self.attach()
    }

    #[cfg(test)]
    pub(super) fn replayed_for_test(&self) -> crate::record::ControlState {
        self.run.replayed(self.agent)
    }

    #[cfg(test)]
    pub(crate) fn sync_count(&self) -> u64 {
        self.run.sync_count()
    }

    #[cfg(test)]
    pub(crate) fn assert_synced_through(&self, commit: u64) {
        self.run.assert_synced_through(commit);
    }

    #[cfg(test)]
    /// The line each sync set out to certify, in order.
    pub(crate) fn sync_targets(&self) -> Vec<u64> {
        self.run.sync_targets()
    }

    #[cfg(test)]
    pub(crate) fn certified(&self) -> u64 {
        self.run.certified()
    }

    #[cfg(test)]
    pub(crate) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.run.before_sync(before);
    }

    #[cfg(test)]
    pub(crate) fn fail_after(&self, bytes: usize) {
        self.run.fail_after(bytes);
    }

    #[cfg(test)]
    pub(crate) fn poison_append(&self) {
        self.run.poison();
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests;
