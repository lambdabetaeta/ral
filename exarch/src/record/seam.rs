//! Handles on the run writer, fixed to an agent where appropriate.

use super::context::Context;
use super::log::{Log, ReadStep};
use super::{
    AgentId, Cause, Commit, Control, ControlState, Cursor, Failure, Forest, NonEmpty, Publish,
    Record, Recorded, Resumed, Started, Transient, Unavailable, judge,
};
use crate::failure::RecordingStage;
use ral_core::own::OwnDir;
use ral_core::process::{ScopeNode, SessionScope};
use std::{fmt, fs::File, io, sync::Arc};

pub(crate) enum Group<'a> {
    Steps {
        agent: AgentId,
        state: &'a mut ControlState,
        records: NonEmpty<Record>,
    },
    Born {
        agent: AgentId,
        records: NonEmpty<Record>,
        inherited_from: Option<&'a Context>,
    },
    Rows {
        agent: AgentId,
        records: NonEmpty<Record>,
    },
}

#[derive(Clone)]
pub(crate) struct RunLog(Arc<Log>);

impl fmt::Debug for RunLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunLog").finish_non_exhaustive()
    }
}

impl RunLog {
    pub(crate) fn found(
        dir: &OwnDir,
        scope: &SessionScope,
        sink: Box<dyn Publish>,
        started: Started,
        system: String,
    ) -> Result<(Self, ControlState, Commit), Unavailable> {
        let run = Self(Arc::new(Log::founding(dir, scope, sink)));
        let (commit, state) = run.found_head(started, system)?;
        Ok((run, state, commit))
    }

    fn found_head(
        &self,
        started: Started,
        system: String,
    ) -> Result<(Commit, ControlState), Unavailable> {
        let (agent, records) = judge::found(started, system).first;
        let mut slices = self.commit_with(NonEmpty::one(Group::Born {
            agent,
            records,
            inherited_from: None,
        }))?;
        let (commit, state) = slices.pop().expect("one founding group");
        Ok((commit, state.expect("founding opens a state")))
    }

    pub(crate) fn reopen(
        dir: &OwnDir,
        file: File,
        written: Cursor,
        forest: Forest,
        scope: &SessionScope,
        sink: Box<dyn Publish>,
    ) -> io::Result<Self> {
        Ok(Self(Arc::new(Log::reopen(
            dir, file, written, forest, scope, sink,
        )?)))
    }

    pub(crate) fn emitter(&self, agent: AgentId) -> Emitter {
        Emitter {
            run: self.clone(),
            agent,
        }
    }

    pub(crate) fn allocate(&self) -> Result<AgentId, Unavailable> {
        self.0.allocate()
    }

    pub(crate) fn subtree(&self, target: AgentId) -> Result<Vec<AgentId>, Unavailable> {
        self.0.subtree(target)
    }

    pub(crate) fn with_forest<T>(&self, f: impl FnOnce(&Forest) -> T) -> Result<T, Unavailable> {
        self.0.with_forest(f)
    }

    pub(crate) fn written(&self) -> Result<Cursor, Unavailable> {
        self.0.written()
    }

    pub(crate) fn has_head(&self, agent: AgentId) -> bool {
        self.0.has_head(agent)
    }

    pub(crate) fn closed_at(&self, agent: AgentId) -> Option<u64> {
        self.0.closed_at(agent)
    }

    pub(crate) fn check_available(&self) -> Result<(), Unavailable> {
        self.0.health()
    }

    pub(crate) fn name_releasable(&self, agent: AgentId) -> bool {
        self.0.name_releasable(agent)
    }

    /// Install a notification that never enters a mailbox cell or this log.
    pub(crate) fn bind_cut_wake(&self, wake: impl Fn(Option<AgentId>) + Send + Sync + 'static) {
        self.0.bind_cut_wake(wake);
    }

    pub(crate) fn seal_root(&self, root: AgentId, cause: Cause) {
        self.seal_roots([(root, cause)]);
    }

    pub(crate) fn seal_roots(&self, cuts: impl IntoIterator<Item = (AgentId, Cause)>) {
        self.0.seal_roots(cuts);
    }

    pub(crate) fn wake_tree(&self, root: AgentId) {
        self.0.wake_cut(Some(root));
    }

    pub(crate) fn seal_run(&self) {
        self.0.seal_run();
    }

    pub(crate) fn ensure_synced(&self, target: u64) -> Result<(), Unavailable> {
        self.0.ensure_synced(target)
    }

    pub(crate) fn sync_through(&self, target: u64) -> Result<(), Unavailable> {
        self.0.sync_through(target)
    }

    pub(crate) fn commit_with(
        &self,
        groups: NonEmpty<Group<'_>>,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        self.0.append(groups, None, None)
    }

    pub(crate) fn commit_with_at(
        &self,
        groups: NonEmpty<Group<'_>>,
        at: u64,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        self.0.append(groups, Some(at), None)
    }

    pub(crate) fn commit_with_context(
        &self,
        groups: NonEmpty<Group<'_>>,
        at: Option<u64>,
        transcript: (AgentId, &Context),
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        self.0.append(groups, at, Some(transcript))
    }
}

#[derive(Debug, Clone)]
pub struct Reader {
    run: RunLog,
    agent: AgentId,
}

impl Reader {
    pub(crate) fn agent(&self) -> AgentId {
        self.agent
    }

    pub(crate) fn snapshot(&self) -> io::Result<super::Snapshot> {
        self.run.0.snapshot(self.agent)
    }

    /// Each step advances the physical cursor, whether or not it has a slice.
    pub(crate) fn since(
        &self,
        after: Option<Cursor>,
        last_agent: u64,
        until: Option<u64>,
    ) -> io::Result<(u64, impl Iterator<Item = ReadStep> + use<>)> {
        self.run.0.since(self.agent, after, last_agent, until)
    }
}

#[derive(Debug, Clone)]
pub struct Emitter {
    run: RunLog,
    agent: AgentId,
}

impl Emitter {
    pub(crate) fn run(&self) -> &RunLog {
        &self.run
    }

    pub(crate) fn reader(&self) -> Reader {
        Reader {
            run: self.run.clone(),
            agent: self.agent,
        }
    }

    pub(crate) fn attach(
        &self,
        name: String,
        parent: Option<AgentId>,
        resumed: Option<Resumed>,
        scope: &ScopeNode,
    ) -> Result<(), Unavailable> {
        self.run
            .0
            .attach(scope, self.reader(), name, parent, resumed)
    }

    /// Check the writer alone. A closed agent can still certify its final line.
    ///
    /// # Errors
    /// Returns the latched writer failure, if any.
    pub fn check_available(&self) -> Result<(), Unavailable> {
        self.run.0.health()
    }

    pub(crate) fn writable(&self, scope: &ScopeNode) -> Result<(), Unavailable> {
        self.run.0.with_admission(self.agent, scope, false, || ())
    }

    pub(crate) fn admit(&self, scope: &ScopeNode) -> Result<(), Unavailable> {
        self.with_admission(scope, || ())
    }

    pub(crate) fn with_admission<T>(
        &self,
        scope: &ScopeNode,
        admit: impl FnOnce() -> T,
    ) -> Result<T, Unavailable> {
        self.run.0.with_admission(self.agent, scope, true, admit)
    }

    #[cfg(test)]
    pub(crate) fn closed_at(&self) -> Option<u64> {
        self.run.closed_at(self.agent)
    }

    pub(crate) fn fault(&self) -> Option<Arc<Failure>> {
        self.run.0.fault(self.agent)
    }

    pub(crate) fn fail(&self, cause: io::Error) -> Unavailable {
        self.run
            .0
            .fail(RecordingStage::InterruptedCallEvidenceRead, cause)
    }

    pub(crate) fn is_synced(&self) -> bool {
        self.run.0.is_synced(self.agent)
    }

    pub(crate) fn sync(&self) -> Result<(), Unavailable> {
        self.run.sync_through(self.run.0.last(self.agent)?)
    }

    /// Append rows that need neither a control fold nor a context witness.
    ///
    /// # Errors
    /// The writer failed, the agent ended, or the rows require a fold.
    ///
    /// # Panics
    /// Panics if the writer accepts the group but returns no slice.
    pub fn commit(&self, records: NonEmpty<Record>) -> Result<Commit, Unavailable> {
        let mut slices = self.run.commit_with(NonEmpty::one(Group::Rows {
            agent: self.agent,
            records,
        }))?;
        Ok(slices.pop().expect("one stateless group").0)
    }

    pub(crate) fn commit_to(
        &self,
        state: &mut ControlState,
        line: NonEmpty<Control>,
        tail: Vec<Record>,
    ) -> Result<Commit, Unavailable> {
        let records = NonEmpty {
            first: Record::Control(line.first),
            rest: line
                .rest
                .into_iter()
                .map(Record::Control)
                .chain(tail)
                .collect(),
        };
        let mut slices = self.run.commit_with(NonEmpty::one(Group::Steps {
            agent: self.agent,
            state,
            records,
        }))?;
        Ok(slices.pop().expect("one stepping group").0)
    }

    /// Append one presentation or evidence row.
    ///
    /// # Errors
    /// As for [`Self::commit`].
    pub fn emit(&self, record: impl Into<Record>) -> Result<Recorded<Record>, Unavailable> {
        Ok(self
            .commit(NonEmpty::one(record.into()))?
            .into_records()
            .first)
    }

    pub fn emit_or_end(&self, record: impl Into<Record>) {
        drop(self.emit(record));
    }

    pub fn transient(&self, t: Transient) {
        self.run.0.transient(self.agent, t);
    }

    /// Create a fileless emitter for tests.
    ///
    /// # Panics
    /// Panics if the writer refuses the fixture's founding rows.
    #[cfg(test)]
    pub fn none() -> Self {
        let run = RunLog(Arc::new(Log::fileless()));
        let _founding = run
            .found_head(
                Started {
                    lineage: super::Lineage::Found { resumable: false },
                    name: "test".into(),
                    selected: super::Selected::for_test("test"),
                    grants: ral_core::protocol::RecordedGrants::default(),
                },
                String::new(),
            )
            .expect("fileless founding");
        run.ensure_synced(1).expect("fileless founding certifies");
        run.emitter(AgentId::new(0))
    }

    #[cfg(test)]
    pub(crate) fn sync_count(&self) -> u64 {
        self.run.0.sync_count()
    }

    #[cfg(test)]
    pub(crate) fn assert_synced_through(&self, commit: u64) {
        self.run.0.assert_synced_through(commit);
    }

    #[cfg(test)]
    pub(crate) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.run.0.before_sync(before);
    }

    #[cfg(test)]
    pub(crate) fn fail_after(&self, bytes: usize) {
        self.run.0.fail_after(bytes);
    }

    #[cfg(test)]
    pub(crate) fn poison_append(&self) {
        self.run.0.poison_append();
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
