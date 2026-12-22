//! The one writer of a run, and the handles' shared state.

use super::emitter::Publisher;
use super::seam::{Born, Emitter, Reader};
use crate::app::now_unix_ms;
use crate::failure::{ExarchFailure, RecordingFailure, RecordingStage};
use crate::provider::Usage;
use crate::record::context::Context;
use crate::record::{
    AgentId, AppendError, Appended, Cause, Commit, ControlState, Cursor, Decision, End, Failure,
    Forensic, Line, LocalRow, Log, NonEmpty, Pre, ReadStep, Record, Refusal, Resumed, Snapshot,
    Started, Transient, Unavailable,
};
use ral_core::fact::Reason;
use ral_core::own::OwnDir;
use ral_core::process::{CancelCause, FirstFailure, ScopeNode, SessionScope};
use ral_core::sync::{CondvarExt as _, LockExt as _};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::{fmt, io};

type CutWake = Box<dyn Fn(Option<AgentId>) + Send + Sync>;

pub(crate) struct Run {
    state: Mutex<State>,
    changed: Condvar,
    /// First cause wins; latching cancels the root scope. A leaf lock.
    failure: FirstFailure<Arc<Failure>>,
    publisher: Arc<Publisher>,
    /// The log's directory, readable without the lock.
    dir: Option<OwnDir>,
    cut_wake: OnceLock<CutWake>,
    #[cfg(test)]
    syncs: AtomicU64,
}

struct State {
    log: Log,
    /// Human roots: the live scope, or the cause of a volatile cut.
    roots: BTreeMap<AgentId, RootSeal>,
    attached: BTreeSet<AgentId>,
    certified: Cursor,
    syncing: bool,
    ended: bool,
    #[cfg(test)]
    before_sync: Option<Box<dyn FnOnce() -> io::Result<()> + Send>>,
}

enum RootSeal {
    Live(ScopeNode),
    Cut(Arc<Failure>),
}

impl State {
    fn writable(&self, agent: AgentId) -> bool {
        !self.ended
            && self.log.node(agent).is_some_and(|node| {
                node.is_open() && !matches!(self.roots.get(&node.root), Some(RootSeal::Cut(_)))
            })
    }

    fn cut_of(&self, agent: AgentId) -> Option<&Arc<Failure>> {
        match self.roots.get(&self.log.node(agent)?.root)? {
            RootSeal::Cut(cut) => Some(cut),
            RootSeal::Live(_) => None,
        }
    }

    /// An agent that exists takes no line once it is closed, cut or the run sealed.
    fn admit(&self, agents: &[AgentId]) -> Result<(), Unavailable> {
        if agents
            .iter()
            .any(|&id| self.log.node(id).is_some() && !self.writable(id))
        {
            return Err(Unavailable::Ended);
        }
        Ok(())
    }

    fn seal_root(&mut self, root: AgentId, failure: Arc<Failure>) -> Option<ScopeNode> {
        if matches!(self.roots.get(&root), Some(RootSeal::Cut(_))) {
            return None;
        }
        let log = &self.log;
        self.attached
            .retain(|&id| log.node(id).is_some_and(|node| node.root != root));
        match self.roots.insert(root, RootSeal::Cut(failure)) {
            Some(RootSeal::Live(scope)) => Some(scope),
            Some(RootSeal::Cut(_)) | None => None,
        }
    }

    fn publish(&mut self, publisher: &Publisher, commits: &[Commit]) {
        let mut published = Vec::new();
        let mut usage = Usage::default();
        for slice in commits {
            let agent = slice.agent();
            for record in slice.records() {
                if let Record::Forensic(Forensic::UsageDelta { usage: delta, .. }) = record.value()
                {
                    usage += *delta;
                }
            }
            if self.attached.contains(&agent) {
                published.push(slice.clone());
                if self.log.node(agent).is_some_and(|node| !node.is_open()) {
                    let _ = self.attached.remove(&agent);
                    if matches!(self.roots.get(&agent), Some(RootSeal::Live(_))) {
                        drop(self.roots.remove(&agent));
                    }
                }
            }
        }
        publisher.meter().add(usage);
        if let Some(published) = NonEmpty::collect(published) {
            publisher.commit(published);
        }
    }
}

/// The only way to the state. Borrowing it mutably marks it changed, and
/// dropping it then wakes every waiter.
struct Guard<'a> {
    run: &'a Run,
    /// Vacated only while waiting, and on drop.
    state: Option<MutexGuard<'a, State>>,
    changed: bool,
    panicking: bool,
}

impl Guard<'_> {
    fn wait(mut self) -> Result<Self, Unavailable> {
        if std::mem::take(&mut self.changed) {
            self.run.changed.notify_all();
        }
        let state = self.state.take().expect("a guard holds the state");
        let state = self.run.changed.wait_ignore_poison(state);
        if self.run.state.is_poisoned() {
            drop(state);
            return Err(self.run.poisoned());
        }
        self.state = Some(state);
        Ok(self)
    }
}

impl Deref for Guard<'_> {
    type Target = State;

    fn deref(&self) -> &State {
        self.state.as_ref().expect("a guard holds the state")
    }
}

impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.changed = true;
        self.state.as_mut().expect("a guard holds the state")
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let torn = !self.panicking && std::thread::panicking();
        if torn {
            drop(
                self.run
                    .latch(RecordingStage::Append, ral_core::sync::Torn.into()),
            );
        }
        drop(self.state.take());
        if torn || self.changed {
            self.run.changed.notify_all();
        }
    }
}

/// The one sync in flight. Dropping it lets the next begin, latching the
/// failure first if this one panicked.
struct Syncer<'a>(&'a Run);

impl Drop for Syncer<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            drop(self.0.latch(
                RecordingStage::Sync,
                io::Error::other("a thread panicked while syncing the run log"),
            ));
            self.0.wake_cut(None);
        }
        // A poisoned lock has already woken every waiter.
        if let Ok(mut guard) = self.0.lock() {
            guard.syncing = false;
        }
    }
}

impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Run").finish_non_exhaustive()
    }
}

impl Run {
    pub(crate) fn new(log: Log, scope: &SessionScope, publisher: Arc<Publisher>) -> Arc<Self> {
        let dir = log.dir().cloned();
        let run = Self {
            state: Mutex::new(State {
                log,
                roots: BTreeMap::new(),
                attached: BTreeSet::new(),
                certified: Cursor::start(),
                syncing: false,
                ended: false,
                #[cfg(test)]
                before_sync: None,
            }),
            changed: Condvar::new(),
            failure: FirstFailure::default(),
            publisher,
            dir,
            cut_wake: OnceLock::new(),
            #[cfg(test)]
            syncs: AtomicU64::new(0),
        };
        run.failure.bind_root(scope);
        Arc::new(run)
    }

    /// Start a run in `dir` with its founding line, which is durable on return.
    pub(crate) fn found(
        dir: &OwnDir,
        scope: &SessionScope,
        publisher: Arc<Publisher>,
        started: Started,
        system: String,
    ) -> Result<(Arc<Self>, ControlState, Commit), Unavailable> {
        let run = Self::new(Log::founding(dir), scope, publisher);
        let (state, commit) = run.found_head(started, system)?;
        Ok((run, state, commit))
    }

    pub(super) fn found_head(
        &self,
        started: Started,
        system: String,
    ) -> Result<(ControlState, Commit), Unavailable> {
        let mut appended = self.decide(Decision::Found { started, system }, [], None, None)?;
        let commit = appended.commits.pop().expect("a founding has one slice");
        let state = appended.born.expect("founding opens a state");
        let mut guard = self.lock()?;
        guard.certified = guard.log.written();
        #[cfg(any(test, feature = "test-util"))]
        if let Some(dir) = &self.dir {
            #[cfg(test)]
            let _ = self.syncs.fetch_add(1, Ordering::Relaxed);
            crate::crash::certified(dir, guard.certified.commit, guard.certified.end);
        }
        drop(guard);
        Ok((state, commit))
    }

    pub(crate) fn emitter(self: &Arc<Self>, agent: AgentId) -> Emitter {
        Emitter::new(Arc::clone(self), agent)
    }

    fn lock(&self) -> Result<Guard<'_>, Unavailable> {
        let state = self.state.lock_strict().map_err(|_| self.poisoned())?;
        Ok(Guard {
            run: self,
            state: Some(state),
            changed: false,
            panicking: std::thread::panicking(),
        })
    }

    fn poisoned(&self) -> Unavailable {
        let failure = self.latch(RecordingStage::Append, ral_core::sync::Torn.into());
        self.wake_cut(None);
        failure
    }

    fn latch(&self, stage: RecordingStage, error: io::Error) -> Unavailable {
        let failure = self.failure.latch(Arc::new(Failure::recording(
            self.dir.as_ref(),
            stage,
            &error,
        )));
        drop(error);
        Unavailable::Failed(failure)
    }

    pub(super) fn fail(&self, stage: RecordingStage, error: io::Error) -> Unavailable {
        let guard = match self.lock() {
            Ok(guard) => guard,
            Err(failure) => return failure,
        };
        let failure = self.latch(stage, error);
        drop(guard);
        self.wake_cut(None);
        failure
    }

    fn health(&self) -> Result<(), Unavailable> {
        if self.state.is_poisoned() {
            return Err(self.poisoned());
        }
        self.failure
            .cause()
            .map_or(Ok(()), |failure| Err(Unavailable::Failed(failure)))
    }

    /// Return once every line through `line` is durable. A certified line stays
    /// certified after the run has failed.
    pub(crate) fn certify(&self, line: u64) -> Result<(), Unavailable> {
        let mut guard = self.lock()?;
        loop {
            if line <= guard.certified.commit {
                return Ok(());
            }
            self.health()?;
            if !guard.syncing {
                break;
            }
            guard = guard.wait()?;
        }
        let reached = guard.log.written();
        assert!(line <= reached.commit, "cannot certify an unwritten line");
        let file = guard.log.sync_handle();
        #[cfg(test)]
        let before = guard.before_sync.take();
        guard.syncing = true;
        drop(guard);
        let _syncer = Syncer(self);
        #[cfg(test)]
        {
            let _ = self.syncs.fetch_add(1, Ordering::Relaxed);
            if let Some(before) = before {
                before().map_err(|error| self.fail(RecordingStage::Sync, error))?;
            }
        }
        if let Some(file) = file {
            file.sync_data()
                .map_err(|error| self.fail(RecordingStage::Sync, error))?;
        }
        let mut guard = self.lock()?;
        self.health()?;
        guard.certified = reached;
        self.publisher.synced(reached.commit);
        drop(guard);
        #[cfg(any(test, feature = "test-util"))]
        if let Some(dir) = &self.dir {
            crate::crash::certified(dir, reached.commit, reached.end);
        }
        Ok(())
    }

    pub(crate) fn bind_cut_wake(&self, wake: impl Fn(Option<AgentId>) + Send + Sync + 'static) {
        assert!(
            self.cut_wake.set(Box::new(wake)).is_ok(),
            "one cut wake per run"
        );
    }

    fn wake_cut(&self, root: Option<AgentId>) {
        if let Some(wake) = self.cut_wake.get() {
            wake(root);
        }
    }

    pub(crate) fn wake_tree(&self, root: AgentId) {
        self.wake_cut(Some(root));
    }

    pub(crate) fn allocate(&self) -> Result<AgentId, Unavailable> {
        let mut guard = self.lock()?;
        self.health()?;
        if guard.ended {
            return Err(Unavailable::Ended);
        }
        match guard.log.allocate() {
            Ok(id) => Ok(id),
            Err(refusal) => {
                let failure = self.latch(
                    RecordingStage::Append,
                    io::Error::other(refusal.to_string()),
                );
                drop(guard);
                self.wake_cut(None);
                Err(failure)
            }
        }
    }

    pub(crate) fn subtree(&self, target: AgentId) -> Result<Vec<AgentId>, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        Ok(guard.log.subtree(target))
    }

    pub(crate) fn written(&self) -> Result<Cursor, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        Ok(guard.log.written())
    }

    pub(crate) fn has_head(&self, agent: AgentId) -> bool {
        self.lock()
            .is_ok_and(|guard| guard.log.node(agent).is_some())
    }

    pub(crate) fn closed_at(&self, agent: AgentId) -> Option<u64> {
        let end = self.lock().ok()?.log.node(agent)?.end;
        match end {
            End::Closed(line) => Some(line),
            End::Open => None,
        }
    }

    pub(crate) fn name_releasable(&self, agent: AgentId) -> bool {
        self.lock().is_ok_and(|guard| {
            self.health().is_ok()
                && guard.log.node(agent).is_some_and(
                    |node| matches!(node.end, End::Closed(line) if line <= guard.certified.commit),
                )
        })
    }

    pub(crate) fn check_available(&self) -> Result<(), Unavailable> {
        self.health()
    }

    pub(crate) fn seal_root(&self, root: AgentId, cause: Cause) {
        self.seal_roots([(root, cause)]);
    }

    pub(crate) fn seal_roots(&self, cuts: impl IntoIterator<Item = (AgentId, Cause)>) {
        if let Ok(mut guard) = self.lock() {
            for (root, cause) in cuts {
                drop(guard.seal_root(
                    root,
                    Arc::new(Failure::new(cause, io::ErrorKind::BrokenPipe)),
                ));
            }
        }
    }

    pub(crate) fn seal_run(&self) {
        if let Ok(mut guard) = self.lock() {
            guard.ended = true;
            guard.attached.clear();
        }
    }

    pub(super) fn with_admission<T>(
        &self,
        agent: AgentId,
        scope: &ScopeNode,
        attached: bool,
        admit: impl FnOnce() -> T,
    ) -> Result<T, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        if guard.writable(agent)
            && !scope.is_cancelled()
            && (!attached || guard.attached.contains(&agent))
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
        let mut guard = self.lock()?;
        self.health()?;
        if !guard.writable(agent) || scope.is_cancelled() || guard.attached.contains(&agent) {
            return Err(Unavailable::Ended);
        }
        let node = guard.log.node(agent).expect("writable agent exists");
        let (root, birth) = (node.root, node.birth);
        if birth > guard.certified.commit {
            return Err(Unavailable::Ended);
        }
        if agent == root {
            let _ = guard.roots.insert(agent, RootSeal::Live(scope.clone()));
        }
        self.publisher.born(
            agent,
            Born {
                cursor: guard.log.written(),
                through: guard.certified.commit,
                name,
                parent,
                resumed,
                reader,
            },
        );
        let _ = guard.attached.insert(agent);
        drop(guard);
        Ok(())
    }

    pub(super) fn transient(&self, agent: AgentId, event: Transient) {
        if let Ok(guard) = self.lock()
            && self.health().is_ok()
            && guard.attached.contains(&agent)
        {
            self.publisher.transient(agent, event);
        }
    }

    pub(super) fn fault(&self, agent: AgentId) -> Option<Arc<Failure>> {
        match self.lock() {
            Ok(guard) => self
                .failure
                .cause()
                .or_else(|| guard.cut_of(agent).cloned()),
            Err(Unavailable::Failed(failure)) => Some(failure),
            Err(Unavailable::Ended) => None,
        }
    }

    /// The latest line that touched `agent`.
    pub(super) fn last(&self, agent: AgentId) -> Result<u64, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        guard
            .log
            .node(agent)
            .map(|node| node.last)
            .ok_or(Unavailable::Ended)
    }

    pub(super) fn is_synced(&self, agent: AgentId) -> bool {
        self.lock().is_ok_and(|guard| {
            self.health().is_ok()
                && guard
                    .log
                    .node(agent)
                    .is_some_and(|node| node.last <= guard.certified.commit)
        })
    }

    /// The certified line, and `agent`'s slices past `after` up to `until`.
    pub(super) fn since(
        &self,
        agent: AgentId,
        after: Option<Cursor>,
        last_agent: u64,
        until: Option<u64>,
    ) -> io::Result<(u64, impl Iterator<Item = ReadStep> + use<>)> {
        let guard = self.lock()?;
        self.health()?;
        let steps = guard.log.since(agent, after, last_agent, until)?;
        Ok((guard.certified.commit, steps))
    }

    pub(super) fn snapshot(&self, agent: AgentId) -> io::Result<Snapshot> {
        let guard = self.lock()?;
        self.health()?;
        guard.log.snapshot(agent, guard.certified)
    }

    /// Write `decision` as one line, stepping the `held` folds it touches. A
    /// `context` of the line's transcript agent admits and then folds its rows.
    ///
    /// # Errors
    /// The writer failed or an agent ended, or the log refused the decision
    /// and cut the roots it touched.
    pub(super) fn decide<'a>(
        &self,
        decision: Decision,
        held: impl IntoIterator<Item = (AgentId, &'a mut ControlState)>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Appended, Unavailable> {
        let line = Line::Decision(decision);
        let named = line.agents();
        self.write(named, held, context, at, |_| Ok(line))
    }

    /// As [`Self::decide`], for a decision whose fields come from the state
    /// before it: `build` reads it under the lock, through the builders of
    /// [`Pre`]. `agent` is the one deciding.
    ///
    /// # Errors
    /// As for [`Self::decide`].
    pub(super) fn decide_by<'a>(
        &self,
        agent: AgentId,
        build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
        held: impl IntoIterator<Item = (AgentId, &'a mut ControlState)>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Appended, Unavailable> {
        self.write(vec![agent], held, context, at, |pre| {
            build(pre).map(Line::Decision)
        })
    }

    /// Write `rows` as `agent`'s own line.
    pub(super) fn local(
        &self,
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
        state: Option<&mut ControlState>,
        context: Option<&mut Context>,
        at: Option<u64>,
    ) -> Result<Commit, Unavailable> {
        let line = Line::Local { agent, rows };
        let held = state.map(|state| (agent, state));
        let mut appended = self.write(vec![agent], held, context, at, |_| Ok(line))?;
        Ok(appended
            .commits
            .pop()
            .expect("a local line has one participant"))
    }

    /// Build, append and publish one line under the lock. A refusal cuts the
    /// roots of the `named` agents and of those the line names. A failed run
    /// wakes its cells.
    fn write<'a>(
        &self,
        mut named: Vec<AgentId>,
        held: impl IntoIterator<Item = (AgentId, &'a mut ControlState)>,
        context: Option<&mut Context>,
        at: Option<u64>,
        build: impl FnOnce(&Pre<'_>) -> Result<Line, Refusal>,
    ) -> Result<Appended, Unavailable> {
        let mut held: Vec<_> = held.into_iter().collect();
        let written = (|| {
            let mut guard = self.lock()?;
            self.health()?;
            if guard.ended {
                return Err(Unavailable::Ended);
            }
            guard.admit(&named)?;
            let at = at.unwrap_or_else(now_unix_ms);
            let built = build(&guard.log.pre(at, &held, context.as_deref()));
            let line = match built {
                Ok(line) => line,
                Err(refusal) => return Err(self.cut(guard, &named, &refusal)),
            };
            let agents = line.agents();
            guard.admit(&agents)?;
            named.extend(agents);
            match guard.log.append(line, &mut held, context, at) {
                Ok(appended) => {
                    guard.publish(&self.publisher, &appended.commits);
                    Ok(appended)
                }
                Err(AppendError::Refused(refusal)) => Err(self.cut(guard, &named, &refusal)),
                Err(AppendError::Failed(error)) => Err(self.latch(RecordingStage::Append, error)),
                Err(AppendError::Broken) => Err(self.latch(
                    RecordingStage::Append,
                    io::Error::other("an earlier write to the run log failed"),
                )),
            }
        })();
        written.inspect_err(|error| {
            if matches!(error, Unavailable::Failed(_)) {
                self.wake_cut(None);
            }
        })
    }

    /// A refused line cuts every root it touched, and cancels their work.
    fn cut(&self, mut guard: Guard<'_>, named: &[AgentId], refusal: &Refusal) -> Unavailable {
        let roots: BTreeSet<_> = named
            .iter()
            .filter_map(|&id| guard.log.node(id).map(|node| node.root))
            .collect();
        let refusal = ExarchFailure::Recording(RecordingFailure::Refused(refusal.to_string()));
        let error = ral_core::error::Error::new(Reason::host(&refusal));
        let failure = Arc::new(Failure::new(
            Cause::Refused(error.into()),
            io::ErrorKind::InvalidData,
        ));
        let scopes: Vec<_> = roots
            .iter()
            .filter_map(|&root| guard.seal_root(root, failure.clone()))
            .collect();
        drop(guard);
        for scope in scopes {
            scope.cancel(CancelCause::Cancelled);
        }
        for root in roots {
            self.wake_cut(Some(root));
        }
        Unavailable::Ended
    }
}

#[cfg(test)]
impl Run {
    /// `agent`'s state as replaying the run's lines gives it.
    pub(super) fn replayed(&self, agent: AgentId) -> ControlState {
        self.lock().expect("run lock intact").log.replayed(agent)
    }

    pub(super) fn sync_count(&self) -> u64 {
        self.syncs.load(Ordering::Relaxed)
    }

    pub(super) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.lock().expect("run lock intact").before_sync = Some(Box::new(before));
    }

    pub(super) fn assert_synced_through(&self, commit: u64) {
        assert!(self.lock().expect("run lock intact").certified.commit >= commit);
    }

    pub(super) fn fail_after(&self, bytes: usize) {
        self.lock().expect("run lock intact").log.fail_after(bytes);
    }

    pub(super) fn poison(&self) {
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = self.lock().expect("run lock intact");
                panic!("injected run-lock poison");
            }))
            .is_err()
        );
    }
}
