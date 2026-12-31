//! Handles on the exarchate's writer, fixed to an agent where appropriate.

use super::Exarchate;
use crate::failure::RecordingStage;
use crate::record::context::Context;
use crate::record::{
    AgentId, Authored, Commit, Failure, LocalControl, LocalRow, NonEmpty, Record, Recorded,
    SideRow, Transient, Unavailable,
};
#[cfg(test)]
use ral_core::process::{ScopeNode, SessionScope};
use std::{io, sync::Arc};
#[cfg(test)]
use {
    crate::record::{Decision, ModelSelection, Started},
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

#[derive(Debug, Clone)]
pub struct Emitter {
    exarchate: Arc<Exarchate>,
    agent: AgentId,
}

impl Emitter {
    pub(crate) fn new(exarchate: Arc<Exarchate>, agent: AgentId) -> Self {
        Self { exarchate, agent }
    }

    pub(crate) fn exarchate(&self) -> &Arc<Exarchate> {
        &self.exarchate
    }

    pub(crate) fn id(&self) -> AgentId {
        self.agent
    }

    pub(crate) fn attach(&self) -> Result<(), Unavailable> {
        self.exarchate.attach(self.agent)
    }

    /// Check the writer alone. A closed agent can still certify its final line.
    ///
    /// # Errors
    /// Returns the latched writer failure, if any.
    pub fn check_available(&self) -> Result<(), Unavailable> {
        self.exarchate.health()
    }

    pub(crate) fn admit(&self) -> Result<(), Unavailable> {
        self.with_admission(|| ())
    }

    pub(crate) fn with_admission<T>(&self, admit: impl FnOnce() -> T) -> Result<T, Unavailable> {
        self.exarchate.with_admission(self.agent, admit)
    }

    #[cfg(test)]
    pub(crate) fn closed_at(&self) -> Option<u64> {
        self.exarchate.closed_at(self.agent)
    }

    pub(crate) fn fault(&self) -> Option<Arc<Failure>> {
        self.exarchate.fault(self.agent)
    }

    pub(crate) fn fail(&self, cause: io::Error) -> Unavailable {
        self.exarchate
            .fail(RecordingStage::InterruptedCallEvidenceRead, cause)
    }

    #[cfg(test)]
    pub(crate) fn is_synced(&self) -> bool {
        self.exarchate.is_synced(self.agent)
    }

    /// Return once this agent's latest line is durable.
    pub(crate) fn certify(&self) -> Result<(), Unavailable> {
        self.exarchate.certify(self.exarchate.last(self.agent)?)
    }

    fn append(
        &self,
        rows: NonEmpty<LocalRow>,
        context: Option<&mut Context>,
    ) -> Result<Commit, Unavailable> {
        self.exarchate
            .lock()?
            .local(self.agent, rows, context, None)
    }

    /// Append transcript and side rows as one line; `context` admits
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
    pub fn commit(&self, rows: NonEmpty<SideRow>) -> Result<Commit, Unavailable> {
        self.append(rows.map(|row| LocalRow::Authored(row.into())), None)
    }

    /// Append one side row.
    ///
    /// # Errors
    /// As for [`Self::commit`].
    pub fn emit(&self, row: impl Into<SideRow>) -> Result<Recorded<Record>, Unavailable> {
        Ok(self.commit(NonEmpty::one(row.into()))?.into_records().first)
    }

    pub fn emit_or_end(&self, row: impl Into<SideRow>) {
        drop(self.emit(row));
    }

    pub fn transient(&self, t: Transient) {
        self.exarchate.transient(self.agent, t);
    }

    /// The root of a new exarchate, and its directory.
    ///
    /// # Panics
    /// Panics if the exarchate cannot be started.
    #[cfg(test)]
    pub fn for_test() -> (TestDir, Self) {
        let dir = OwnDir::for_test("emitter").expect("a test directory");
        let starting = Decision::Start {
            started: Started {
                name: "test".into(),
                selected: ModelSelection::for_test("test"),
                grants: ral_core::protocol::RecordedGrants::default(),
                began: None,
            },
            tools: false,
            place: None,
            returns: false,
            machine: false,
            system: String::new(),
        };
        let (exarchate, _) =
            Exarchate::start(&dir, &SessionScope::default(), starting).expect("a start line");
        (dir, exarchate.emitter(AgentId::new(0)))
    }

    /// [`Self::attach`], for an agent no mailbox owns: seat it under `home` first.
    #[cfg(test)]
    pub(crate) fn attach_for_test(
        &self,
        name: &str,
        parent: Option<AgentId>,
        home: &ScopeNode,
    ) -> Result<(), Unavailable> {
        self.exarchate.seat_for_test(self.agent, name, parent, home);
        self.attach()
    }

    #[cfg(test)]
    pub(super) fn replayed_for_test(&self) -> crate::record::ControlState {
        self.exarchate.replayed(self.agent)
    }

    #[cfg(test)]
    pub(crate) fn sync_count(&self) -> u64 {
        self.exarchate.sync_count()
    }

    #[cfg(test)]
    pub(crate) fn assert_synced_through(&self, commit: u64) {
        self.exarchate.assert_synced_through(commit);
    }

    #[cfg(test)]
    /// The line each sync set out to certify, in order.
    pub(crate) fn sync_targets(&self) -> Vec<u64> {
        self.exarchate.sync_targets()
    }

    #[cfg(test)]
    pub(crate) fn certified(&self) -> u64 {
        self.exarchate.certified()
    }

    #[cfg(test)]
    pub(crate) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.exarchate.before_sync(before);
    }

    #[cfg(test)]
    pub(crate) fn fail_after(&self, bytes: usize) {
        self.exarchate.fail_after(bytes);
    }

    #[cfg(test)]
    pub(crate) fn poison_append(&self) {
        self.exarchate.poison();
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests;
