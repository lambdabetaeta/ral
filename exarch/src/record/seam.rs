//! Handles on the run writer, fixed to an agent where appropriate.

use super::context::Context;
use super::decision::Pre;
use super::log::{Log, ReadStep};
use super::{
    AgentId, Authored, Cause, Commit, ControlState, Cursor, Decision, Failure, Forest,
    LocalControl, LocalRow, NonEmpty, Presentation, Publish, Record, Recorded, Refusal, Resumed,
    Started, Transient, Unavailable,
};
use crate::failure::RecordingStage;
use ral_core::own::OwnDir;
use ral_core::process::{ScopeNode, SessionScope};
use std::{fmt, fs::File, io, sync::Arc};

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
        let mut slices = self.decide(Decision::Found { started, system }, [], None, None)?;
        let (commit, state) = slices.pop().expect("a founding has one slice");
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

    /// Write `decision` as one line, stepping the `held` folds it touches, and
    /// return one slice per agent it shows rows to, in the order it first does.
    /// A newborn's slice carries its opened state. A fire without a wakeup
    /// shows no rows. A `context` of the line's transcript agent admits and
    /// then folds its rows.
    ///
    /// # Errors
    /// The writer failed or an agent ended, or the log refused the decision
    /// and cut the roots it touched.
    pub(crate) fn decide<'a>(
        &self,
        decision: Decision,
        held: impl IntoIterator<Item = (AgentId, &'a mut ControlState)>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        self.0
            .decide(decision, held.into_iter().collect(), context, at)
    }

    /// As [`Self::decide`], for a decision whose fields come from the state
    /// before it: `build` reads it under the log's lock, through the builders
    /// of [`Pre`]. `agent` is the one deciding.
    ///
    /// # Errors
    /// As for [`Self::decide`].
    pub(crate) fn decide_by<'a>(
        &self,
        agent: AgentId,
        build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
        held: impl IntoIterator<Item = (AgentId, &'a mut ControlState)>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Vec<(Commit, Option<ControlState>)>, Unavailable> {
        self.0
            .decide_by(agent, build, held.into_iter().collect(), context, at)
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

    /// Append one agent's rows as a line of its own. `state` is stepped over
    /// the control rows; `context` admits and folds the transcript rows.
    ///
    /// # Errors
    /// The writer failed, the agent ended, or the log refused the line.
    pub(crate) fn local(
        &self,
        rows: NonEmpty<LocalRow>,
        state: Option<&mut ControlState>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Commit, Unavailable> {
        self.run.0.local(self.agent, rows, state, context, at)
    }

    /// Append rows that need neither a control fold nor a context witness.
    ///
    /// # Errors
    /// As for [`Self::local`].
    pub fn commit(&self, rows: NonEmpty<Presentation>) -> Result<Commit, Unavailable> {
        self.local(
            rows.map(|row| LocalRow::Authored(row.into())),
            None,
            None,
            None,
        )
    }

    /// Append `line` and then `tail` as a local line, stepping `state` over the
    /// control rows; `context` checks the transcript rows of `tail`.
    pub(crate) fn commit_to(
        &self,
        state: &mut ControlState,
        line: NonEmpty<LocalControl>,
        tail: Vec<Authored>,
        context: Option<&mut Context>,
    ) -> Result<Commit, Unavailable> {
        let rows = NonEmpty {
            first: LocalRow::Control(line.first),
            rest: line
                .rest
                .into_iter()
                .map(LocalRow::Control)
                .chain(tail.into_iter().map(LocalRow::Authored))
                .collect(),
        };
        self.local(rows, Some(state), context, None)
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
    pub(super) fn replayed_for_test(&self) -> ControlState {
        self.run.0.replayed(self.agent)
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
