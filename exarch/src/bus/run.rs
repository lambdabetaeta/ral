//! The run and its one lock: the log, the desks of the living, and the volatile marks beside them.

use super::desk::{Desk, Queued, View};
use super::emitter::Publisher;
use super::mailbox::AgentIdentity;
use super::seam::{Born, Emitter, Reader};
use crate::app::now_unix_ms;
use crate::failure::{ExarchFailure, RecordingFailure, RecordingStage};
use crate::provider::Usage;
use crate::record::context::Context;
use crate::record::{
    AgentId, AppendError, Appended, Cause, Commit, ControlState, Cursor, Decision, End, Failure,
    Forensic, Line, LocalRow, Log, NonEmpty, Post, PostId, Pre, ReadStep, Record, Refusal, Resumed,
    Snapshot, Transient, Unavailable,
};
#[cfg(test)]
use crate::record::{Draft, Started, recover::Unwritten};
use ral_core::fact::Reason;
use ral_core::own::OwnDir;
use ral_core::process::{CancelCause, FirstFailure, ScopeNode, SessionScope};
use ral_core::sync::{CondvarExt as _, LockExt as _};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use std::{fmt, io};

pub(crate) struct Run {
    state: Mutex<State>,
    changed: Condvar,
    /// First cause wins; latching cancels the root scope. A leaf lock.
    failure: FirstFailure<Arc<Failure>>,
    publisher: Arc<Publisher>,
    /// The log's directory, readable without the lock.
    dir: Option<OwnDir>,
    #[cfg(test)]
    syncs: Mutex<Vec<u64>>,
    #[cfg(test)]
    notifications: AtomicU64,
}

pub(super) struct State {
    pub(super) log: Log,
    pub(super) desks: BTreeMap<AgentId, Desk>,
    /// Human roots: the live scope, or the cause of a volatile cut.
    roots: BTreeMap<AgentId, RootSeal>,
    attached: BTreeSet<AgentId>,
    pub(super) certified: Cursor,
    syncing: bool,
    /// A [`super::Hold`] lives: no owner takes up an item.
    pub(super) held: bool,
    ended: bool,
    #[cfg(test)]
    before_sync: Option<Box<dyn FnOnce() -> io::Result<()> + Send>>,
}

enum RootSeal {
    Live(ScopeNode),
    Cut(Arc<Failure>),
}

impl State {
    pub(super) fn attached(&self, agent: AgentId) -> bool {
        self.attached.contains(&agent)
    }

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

    /// A run that has ended takes no line, nor does an agent that is closed or cut.
    /// A newborn is not an agent yet.
    fn admit(&self, agents: &[AgentId]) -> Result<(), Unavailable> {
        if self.ended {
            return Err(Unavailable::Ended);
        }
        for &id in agents {
            if self.log.node(id).is_some_and(|node| !node.is_open()) {
                return Err(Unavailable::Ended);
            }
            if let Some(cut) = self.cut_of(id) {
                return Err(Unavailable::Failed(cut.clone()));
            }
        }
        Ok(())
    }

    /// Posts that left the mail take their payloads with them.
    fn prune_payloads(&mut self) {
        let log = &self.log;
        for (&agent, desk) in &mut self.desks {
            let mail = log.control(agent).map(ControlState::mail);
            desk.payloads
                .retain(|&post, _| mail.is_some_and(|mail| mail.post(post).is_some()));
        }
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
pub(super) struct Guard<'a> {
    run: &'a Run,
    /// Vacated only while waiting, and on drop.
    state: Option<MutexGuard<'a, State>>,
    changed: bool,
    panicking: bool,
}

impl Guard<'_> {
    /// Release the lock until something changes, or `timeout` passes.
    pub(super) fn wait(mut self, timeout: Option<Duration>) -> Result<Self, Unavailable> {
        if std::mem::take(&mut self.changed) {
            self.run.notify();
        }
        let state = self.state.take().expect("a guard holds the state");
        let state = match timeout {
            Some(timeout) => {
                self.run
                    .changed
                    .wait_timeout_ignore_poison(state, timeout)
                    .0
            }
            None => self.run.changed.wait_ignore_poison(state),
        };
        if self.run.state.is_poisoned() {
            drop(state);
            return Err(self.run.poisoned());
        }
        self.state = Some(state);
        Ok(self)
    }

    fn latch(&mut self, stage: RecordingStage, error: io::Error) -> Unavailable {
        self.changed = true;
        self.run.latch(stage, error)
    }

    /// Whether `agent`, living under `scope`, still takes work.
    pub(super) fn live(&self, agent: AgentId, scope: &ScopeNode) -> Result<(), Unavailable> {
        self.run.health()?;
        if self.writable(agent) && !scope.is_cancelled() {
            Ok(())
        } else {
            Err(Unavailable::Ended)
        }
    }

    /// The desk of a live `agent`.
    pub(super) fn owner(&self, agent: AgentId, scope: &ScopeNode) -> Result<&Desk, Unavailable> {
        self.live(agent, scope)?;
        self.desks.get(&agent).ok_or(Unavailable::Ended)
    }

    pub(super) fn view(&self, who: &AgentIdentity) -> Result<View<'_>, Unavailable> {
        let (Some(node), Some(control)) = (self.log.node(who.id), self.log.control(who.id)) else {
            return Err(Unavailable::Ended);
        };
        Ok(View {
            node,
            control,
            desk: self.desks.get(&who.id),
            live: self.live(who.id, &who.home).is_ok(),
        })
    }

    /// Append, drop the payloads of posts that left the mail, install `arrival`
    /// under the post it became, and publish the slices.
    pub(super) fn append(
        &mut self,
        line: Line,
        context: Option<&mut Context>,
        arrival: Option<(AgentId, Queued)>,
    ) -> Result<Appended, Unavailable> {
        self.append_at(line, context, arrival, now_unix_ms())
    }

    /// Append `rows` as `agent`'s own line: its slice.
    pub(super) fn local(
        &mut self,
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
        context: Option<&mut Context>,
        arrival: Option<Queued>,
    ) -> Result<Commit, Unavailable> {
        let mut appended = self.append(
            Line::Local { agent, rows },
            context,
            arrival.map(|queued| (agent, queued)),
        )?;
        Ok(appended
            .commits
            .pop()
            .expect("a local line has one participant"))
    }

    fn append_at(
        &mut self,
        line: Line,
        context: Option<&mut Context>,
        arrival: Option<(AgentId, Queued)>,
        at: u64,
    ) -> Result<Appended, Unavailable> {
        self.run.health()?;
        let named = line.agents();
        self.admit(&named)?;
        match self.log.append(line, context, at) {
            Ok(appended) => {
                let run = self.run;
                let state = &mut **self;
                state.prune_payloads();
                if let Some((agent, queued)) = arrival
                    && let Some(commit) = appended.commits.iter().find(|c| c.agent() == agent)
                    && let Some(desk) = state.desks.get_mut(&agent)
                {
                    desk.enqueue(PostId::of(commit), queued);
                }
                state.publish(&run.publisher, &appended.commits);
                Ok(appended)
            }
            Err(AppendError::Refused(refusal)) => Err(self.cut(&named, &refusal)),
            Err(AppendError::Failed(error)) => Err(self.latch(RecordingStage::Append, error)),
            Err(AppendError::Broken) => Err(self.latch(
                RecordingStage::Append,
                io::Error::other("an earlier write to the run log failed"),
            )),
        }
    }

    /// As [`Self::append`], for a decision whose fields come from the state
    /// before it, read through the builders of [`Pre`]. `agent` is the one
    /// deciding, `at` the line's time.
    pub(super) fn decide(
        &mut self,
        agent: AgentId,
        context: Option<&mut Context>,
        arrival: Option<(AgentId, Queued)>,
        at: u64,
        build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
    ) -> Result<Appended, Unavailable> {
        self.run.health()?;
        self.admit(&[agent])?;
        let built = build(&self.log.pre(at, context.as_deref()));
        match built {
            Ok(decision) => self.append_at(Line::Decision(decision), context, arrival, at),
            Err(refusal) => Err(self.cut(&[agent], &refusal)),
        }
    }

    /// A refused line cuts every root it touched, and cancels their work.
    fn cut(&mut self, named: &[AgentId], refusal: &Refusal) -> Unavailable {
        let roots: BTreeSet<_> = named
            .iter()
            .filter_map(|&id| self.log.node(id).map(|node| node.root))
            .collect();
        let refusal = ExarchFailure::Recording(RecordingFailure::Refused(refusal.to_string()));
        let error = ral_core::error::Error::new(Reason::host(&refusal));
        let failure = Arc::new(Failure::new(
            Cause::Refused(error.into()),
            io::ErrorKind::InvalidData,
        ));
        for root in roots {
            if let Some(scope) = self.seal_root(root, failure.clone()) {
                scope.cancel(CancelCause::Cancelled);
            }
        }
        Unavailable::Ended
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
            drop(self.latch(RecordingStage::Append, ral_core::sync::Torn.into()));
        }
        drop(self.state.take());
        if self.changed {
            self.run.notify();
        }
    }
}

/// The one sync in flight. Dropping it lets the next begin, latching the
/// failure first if this one panicked.
struct Syncer<'a>(&'a Run);

impl Drop for Syncer<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            drop(self.0.fail(
                RecordingStage::Sync,
                io::Error::other("a thread panicked while syncing the run log"),
            ));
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
    /// A run over `log`, whose lines so far are durable.
    pub(crate) fn new(log: Log, scope: &SessionScope, publisher: Arc<Publisher>) -> Arc<Self> {
        let certified = log.written();
        let dir = log.dir().cloned();
        let run = Self {
            state: Mutex::new(State {
                log,
                desks: BTreeMap::new(),
                roots: BTreeMap::new(),
                attached: BTreeSet::new(),
                certified,
                syncing: false,
                held: false,
                ended: false,
                #[cfg(test)]
                before_sync: None,
            }),
            changed: Condvar::new(),
            failure: FirstFailure::default(),
            publisher,
            dir,
            #[cfg(test)]
            syncs: Mutex::default(),
            #[cfg(test)]
            notifications: AtomicU64::new(0),
        };
        run.failure.bind_root(scope);
        Arc::new(run)
    }

    /// Start a run in `dir` with its founding line, which is durable on return.
    #[cfg(test)]
    pub(crate) fn found(
        dir: &OwnDir,
        scope: &SessionScope,
        publisher: Arc<Publisher>,
        started: Started,
        system: String,
    ) -> Result<(Arc<Self>, Commit), Unavailable> {
        let mut draft = Draft::founding(dir, now_unix_ms());
        let mut commits = draft
            .push(Line::Decision(Decision::Found { started, system }))
            .expect("a founding line applies to the empty run");
        let recovered = draft.publish(dir).map_err(|unwritten| {
            let (Unwritten::Untouched(error) | Unwritten::Uncertain(error)) = unwritten;
            Unavailable::Failed(Arc::new(Failure::recording(
                Some(dir),
                RecordingStage::Append,
                &error,
            )))
        })?;
        let run = Self::new(recovered.log, scope, publisher);
        let commit = commits.pop().expect("a founding has one slice");
        run.syncs.lock_ignore_poison().push(commit.number());
        Ok((run, commit))
    }

    #[cfg(test)]
    pub(super) fn found_head(
        &self,
        started: Started,
        system: String,
    ) -> Result<Commit, Unavailable> {
        let mut guard = self.lock()?;
        let mut appended = guard.append(
            Line::Decision(Decision::Found { started, system }),
            None,
            None,
        )?;
        guard.certified = guard.log.written();
        drop(guard);
        Ok(appended.commits.pop().expect("a founding has one slice"))
    }

    pub(crate) fn emitter(self: &Arc<Self>, agent: AgentId) -> Emitter {
        Emitter::new(Arc::clone(self), agent)
    }

    pub(super) fn lock(&self) -> Result<Guard<'_>, Unavailable> {
        let state = self.state.lock_strict().map_err(|_| self.poisoned())?;
        Ok(Guard {
            run: self,
            state: Some(state),
            changed: false,
            panicking: std::thread::panicking(),
        })
    }

    fn notify(&self) {
        #[cfg(test)]
        let _ = self.notifications.fetch_add(1, Ordering::Relaxed);
        self.changed.notify_all();
    }

    /// The panicking guard has already woken every waiter.
    fn poisoned(&self) -> Unavailable {
        self.latch(RecordingStage::Append, ral_core::sync::Torn.into())
    }

    /// Wake every parked owner: after a cancellation made outside the lock.
    pub(crate) fn wake(&self) {
        if let Ok(mut guard) = self.lock() {
            guard.changed = true;
        }
    }

    /// Take `agent`'s desk away, for its owner to drop unlocked. A poisoned lock
    /// still yields it, so that whoever waits on its contents is released.
    pub(super) fn unseat(&self, agent: AgentId) -> Option<Desk> {
        self.state.lock_ignore_poison().desks.remove(&agent)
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
        match self.lock() {
            Ok(mut guard) => guard.latch(stage, error),
            Err(failure) => failure,
        }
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
            guard = guard.wait(None)?;
        }
        let reached = guard.log.written();
        if line > reached.commit {
            drop(guard);
            let error = io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "cannot certify line {line}: the run ends at line {}",
                    reached.commit
                ),
            );
            let failure = Failure::recording(self.dir.as_ref(), RecordingStage::Sync, &error);
            return Err(Unavailable::Failed(Arc::new(failure)));
        }
        let sync = guard.log.syncer();
        #[cfg(test)]
        let before = guard.before_sync.take();
        guard.syncing = true;
        drop(guard);
        let _syncer = Syncer(self);
        #[cfg(test)]
        {
            self.syncs.lock_ignore_poison().push(reached.commit);
            if let Some(before) = before {
                before().map_err(|error| self.fail(RecordingStage::Sync, error))?;
            }
        }
        sync().map_err(|error| self.fail(RecordingStage::Sync, error))?;
        let mut guard = self.lock()?;
        self.health()?;
        guard.certified = reached;
        drop(guard);
        #[cfg(any(test, feature = "test-util"))]
        if let Some(dir) = &self.dir {
            crate::crash::certified(dir, reached.commit, reached.end);
        }
        Ok(())
    }

    pub(crate) fn allocate(&self) -> Result<AgentId, Unavailable> {
        let mut guard = self.lock()?;
        self.health()?;
        if guard.ended {
            return Err(Unavailable::Ended);
        }
        match guard.log.allocate() {
            Ok(id) => Ok(id),
            Err(refusal) => Err(guard.latch(
                RecordingStage::Append,
                io::Error::other(refusal.to_string()),
            )),
        }
    }

    pub(crate) fn written(&self) -> Result<Cursor, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        Ok(guard.log.written())
    }

    pub(crate) fn retained_helpers(&self) -> Result<Vec<AgentId>, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        Ok(guard.log.retained_helpers())
    }

    /// The pending post `id` of `agent`.
    pub(crate) fn post(&self, agent: AgentId, id: PostId) -> Option<Post> {
        self.lock().ok()?.log.post(agent, id).cloned()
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

    /// Cut `root`'s work out of the log. The caller cancels its scope, then wakes.
    pub(crate) fn seal_root(&self, root: AgentId, cause: Cause) {
        if let Ok(mut guard) = self.lock() {
            drop(guard.seal_root(
                root,
                Arc::new(Failure::new(cause, io::ErrorKind::BrokenPipe)),
            ));
        }
    }

    /// Cut `root` if `agent`, whose owner is going, is still open under it.
    pub(super) fn cut_abandoned(&self, agent: AgentId, root: AgentId) -> bool {
        let Ok(mut guard) = self.lock() else {
            return false;
        };
        let open = guard.writable(agent);
        if open {
            let cut = Failure::new(Cause::Ended, io::ErrorKind::BrokenPipe);
            drop(guard.seal_root(root, Arc::new(cut)));
        }
        drop(guard);
        open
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
        admit: impl FnOnce() -> T,
    ) -> Result<T, Unavailable> {
        let guard = self.lock()?;
        guard.live(agent, scope)?;
        if guard.attached(agent) {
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

    #[cfg(test)]
    pub(super) fn is_synced(&self, agent: AgentId) -> bool {
        self.lock().is_ok_and(|guard| {
            self.health().is_ok()
                && guard
                    .log
                    .node(agent)
                    .is_some_and(|node| node.last <= guard.certified.commit)
        })
    }

    /// `agent`'s slices past `after` up to `until`.
    pub(super) fn since(
        &self,
        agent: AgentId,
        after: Option<Cursor>,
        last_agent: u64,
        until: Option<u64>,
    ) -> io::Result<impl Iterator<Item = ReadStep> + use<>> {
        let guard = self.lock()?;
        self.health()?;
        guard.log.since(agent, after, last_agent, until)
    }

    /// `agent`'s records through a certified line no earlier than its latest.
    pub(super) fn snapshot(&self, agent: AgentId) -> io::Result<Snapshot> {
        self.certify(self.last(agent)?)?;
        let guard = self.lock()?;
        self.health()?;
        guard.log.snapshot(agent, guard.certified)
    }
}

#[cfg(test)]
impl Run {
    /// Write `decision` as one line.
    pub(super) fn write(
        &self,
        decision: Decision,
        context: Option<&mut Context>,
    ) -> Result<Appended, Unavailable> {
        self.lock()?.append(Line::Decision(decision), context, None)
    }

    /// As [`Guard::decide`].
    pub(super) fn write_built(
        &self,
        agent: AgentId,
        context: Option<&mut Context>,
        at: u64,
        build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
    ) -> Result<Appended, Unavailable> {
        self.lock()?.decide(agent, context, None, at, build)
    }

    pub(super) fn control(&self, agent: AgentId) -> ControlState {
        let guard = self.lock().expect("run lock intact");
        guard.log.control(agent).expect("a born agent").clone()
    }

    /// `rows` as `agent`'s own line, control rows and all.
    pub(super) fn write_rows(
        &self,
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
        context: Option<&mut Context>,
    ) -> Result<Commit, Unavailable> {
        self.lock()?.local(agent, rows, context, None)
    }

    pub(super) fn subtree(&self, agent: AgentId) -> Vec<AgentId> {
        self.lock().expect("run lock intact").log.subtree(agent)
    }

    pub(super) fn notifications(&self) -> u64 {
        self.notifications.load(Ordering::Relaxed)
    }

    pub(super) fn is_held(&self) -> bool {
        self.lock().expect("run lock intact").held
    }

    /// `agent`'s state as replaying the run's lines gives it.
    pub(super) fn replayed(&self, agent: AgentId) -> ControlState {
        self.lock().expect("run lock intact").log.replayed(agent)
    }

    pub(super) fn sync_count(&self) -> u64 {
        self.sync_targets().len() as u64
    }

    pub(super) fn sync_targets(&self) -> Vec<u64> {
        self.syncs.lock_ignore_poison().clone()
    }

    pub(super) fn certified(&self) -> u64 {
        self.lock().expect("run lock intact").certified.commit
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
