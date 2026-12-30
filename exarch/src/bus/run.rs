//! The run and its one lock, over the log, the live agents and the in-memory state.

#[cfg(test)]
use super::emitter::Emitter;
#[cfg(test)]
use super::live::Vitals;
use super::live::{Live, LogCursors};
use super::live_agent::{LiveAgent, View};
use super::mailbox::{AgentAddress, AgentIdentity, PostDetail};
use super::name::NameEntry;
use crate::app::now_unix_ms;
use crate::failure::{RecordingFailure, RecordingStage};
#[cfg(test)]
use crate::provider::ModelSelection;
use crate::provider::Usage;
use crate::record::context::Context;
use crate::record::{
    AgentId, AppendError, Appended, Cause, Commit, Control, ControlState, Cursor, Decision, End,
    Failure, JobId, Line, LocalRow, Log, NonEmpty, PostId, PreState, RECORD, Record, Refusal,
    Token, Transient, Unavailable,
};
#[cfg(test)]
use crate::record::{Draft, Pins, recover::Unwritten};
use ral_core::own::OwnDir;
use ral_core::process::{CancelCause, Deadlines, FirstFailure, RootCause, Scope, SessionScope};
use ral_core::sync::{CondvarExt as _, LockExt as _};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::ops::{Deref, DerefMut};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use std::{fmt, io};

pub(crate) struct Run {
    state: Mutex<State>,
    changed: Condvar,
    /// First cause wins; latching cancels the root scope. A leaf lock.
    failure: FirstFailure<Arc<Failure>>,
    live: Live,
    /// Cancelled, the run has ended; every home is below it.
    root: SessionScope,
    /// The log's directory, readable without the lock.
    dir: OwnDir,
    /// What times this run's idleness and its agents' schedules.
    pub(crate) deadlines: Deadlines,
    #[cfg(test)]
    syncs: Mutex<Vec<u64>>,
    #[cfg(test)]
    notifications: AtomicU64,
    /// How often a holder of the lock has gone to wait.
    #[cfg(test)]
    waits: AtomicU64,
}

pub(super) struct State {
    pub(super) log: Log,
    pub(super) live_agents: BTreeMap<AgentId, LiveAgent>,
    pub(super) names: BTreeMap<Arc<str>, NameEntry>,
    /// How many windows there are.
    windows: usize,
    /// Each window greeted in this life, and the action up to which what it sent is void.
    pub(super) void: BTreeMap<Token, u64>,
    /// When any of this last changed.
    stirred: Instant,
    /// Roots cut in memory; the first cause stands.
    cuts: BTreeMap<AgentId, Arc<Failure>>,
    pub(super) certified: Cursor,
    syncing: bool,
    #[cfg(any(test, feature = "test-util"))]
    before_sync: Option<Box<dyn FnOnce() -> io::Result<()> + Send>>,
    /// Updates recorded for each line after a test starts listening.
    #[cfg(test)]
    said: Option<Vec<RunUpdate>>,
}

/// The run reports this state after a line is written.
#[cfg(test)]
pub(crate) struct RunUpdate {
    pub(crate) line: u64,
    pub(crate) usage: Usage,
    /// Every agent of the forest.
    pub(crate) agents: BTreeMap<AgentId, AgentUpdate>,
}

#[cfg(test)]
pub(crate) struct AgentUpdate {
    pub(crate) live: bool,
    pub(crate) recallable: Vec<String>,
    pub(crate) pins: Pins,
    pub(crate) selected: ModelSelection,
    /// Once its birth is told.
    pub(crate) vitals: Option<Vitals>,
}

impl State {
    fn cut_of(&self, agent: AgentId) -> Option<&Arc<Failure>> {
        self.cuts.get(&self.log.node(agent)?.root)
    }

    pub(super) fn barred(&self) -> bool {
        self.live_agents.values().any(|live| live.bars)
    }

    /// Whether `agent` is open under an uncut root.
    fn open(&self, agent: AgentId) -> bool {
        (self.log.node(agent))
            .is_some_and(|node| node.is_open() && !self.cuts.contains_key(&node.root))
    }

    pub(super) fn others_work(&self, agent: AgentId) -> bool {
        (self.live_agents.iter()).any(|(&id, live)| id != agent && live.active)
    }

    /// Posts that left the mail take their marks and extras with them.
    fn prune_live_agent_posts(&mut self) {
        let log = &self.log;
        for (&agent, live) in &mut self.live_agents {
            let mail = log.control(agent).map(ControlState::mail);
            let pending = |post| mail.is_some_and(|mail| mail.post(post).is_some());
            live.offered_posts.retain(|&post| pending(post));
            live.extras.retain(|&post, _| pending(post));
            live.surfaced.retain(|&post, _| pending(post));
        }
    }

    fn reach(&self) -> LogCursors {
        LogCursors {
            written: self.log.written(),
            certified: self.certified,
        }
    }
}

/// A window, for as long as this lives.
pub(crate) struct Visit(Arc<Run>);

impl Drop for Visit {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            guard.windows -= 1;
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
        #[cfg(test)]
        let _ = self.run.waits.fetch_add(1, Ordering::Relaxed);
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

    pub(super) fn health(&self) -> Result<(), Unavailable> {
        self.run.health()
    }

    /// Health first: a failed run is told as failed, not as ended.
    pub(super) fn check_running(&self) -> Result<(), Unavailable> {
        self.health()?;
        if self.run.root.is_cancelled() {
            Err(Unavailable::Ended)
        } else {
            Ok(())
        }
    }

    /// End the run, and wake its owners.
    fn end(mut self) {
        self.run.root.cancel(RootCause::Cancelled);
        self.changed = true;
    }

    pub(super) fn allocate(&mut self) -> Result<AgentId, Unavailable> {
        self.check_running()?;
        match self.log.allocate() {
            Ok(id) => Ok(id),
            Err(refusal) => Err(self.latch(
                RecordingStage::Append,
                io::Error::other(refusal.to_string()),
            )),
        }
    }

    /// Whether the run goes on and `agent` is open under an uncut root.
    fn writable(&self, agent: AgentId) -> bool {
        !self.run.root.is_cancelled() && self.open(agent)
    }

    /// A run that has ended takes no line, nor does an agent that is closed or cut.
    /// A newborn is not an agent yet.
    fn admit(&self, agents: &[AgentId]) -> Result<(), Unavailable> {
        if self.run.root.is_cancelled() {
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

    /// Return the live state of `agent`, or `None` once it ends.
    pub(super) fn living(&self, agent: AgentId) -> Result<Option<&LiveAgent>, Unavailable> {
        self.health()?;
        Ok(self
            .live_agents
            .get(&agent)
            .filter(|live| self.writable(agent) && !live.who.home.is_cancelled()))
    }

    /// Require `agent` to have live state.
    pub(super) fn live_agent(&self, agent: AgentId) -> Result<&LiveAgent, Unavailable> {
        self.living(agent)?.ok_or(Unavailable::Ended)
    }

    /// As [`Self::live_agent`], to change it.
    pub(super) fn live_agent_mut(&mut self, agent: AgentId) -> Result<&mut LiveAgent, Unavailable> {
        let _ = self.live_agent(agent)?;
        Ok(self.live_agents.get_mut(&agent).expect("read above"))
    }

    /// The job `agent` has open.
    pub(super) fn job(&self, agent: AgentId) -> Option<JobId> {
        self.log.control(agent)?.mail().job()
    }

    pub(super) fn view<'a>(&'a self, who: &'a Arc<AgentIdentity>) -> Result<View<'a>, Unavailable> {
        let (Some(node), Some(control)) = (self.log.node(who.id), self.log.control(who.id)) else {
            return Err(Unavailable::Ended);
        };
        Ok(View {
            log: &self.log,
            who,
            node,
            control,
            live_agent: self.live_agents.get(&who.id),
            live: self.live_agent(who.id).is_ok(),
        })
    }

    /// Append, forget the posts that left the mail, keep `arrival` under the
    /// post it became, and give `Live` the slices.
    pub(super) fn append(
        &mut self,
        line: Line,
        context: Option<&mut Context>,
        arrival: Option<(AgentId, PostDetail)>,
    ) -> Result<Appended, Unavailable> {
        self.append_at(line, context, arrival, now_unix_ms())
    }

    /// Append `rows` as `agent`'s own line: its slice.
    pub(super) fn local(
        &mut self,
        agent: AgentId,
        rows: NonEmpty<LocalRow>,
        context: Option<&mut Context>,
        arrival: Option<PostDetail>,
    ) -> Result<Commit, Unavailable> {
        let mut appended = self.append(
            Line::Local { agent, rows },
            context,
            arrival.map(|extra| (agent, extra)),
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
        arrival: Option<(AgentId, PostDetail)>,
        at: u64,
    ) -> Result<Appended, Unavailable> {
        self.run.health()?;
        let named = line.agents();
        self.admit(&named)?;
        match self.log.append(line, context, at) {
            Ok(appended) => {
                let run = self.run;
                let state = &mut **self;
                state.prune_live_agent_posts();
                for commit in &appended.commits {
                    let (agent, post) = (commit.agent(), PostId::of(commit));
                    let Some(live) = state.live_agents.get_mut(&agent) else {
                        continue;
                    };
                    if let Some(post) = state.log.post(agent, post) {
                        live.arrived(&post.sender);
                    }
                    for record in commit.records() {
                        match record.value() {
                            Record::Control(Control::Stopped) => live.strike(),
                            Record::Control(Control::JobSettled { .. } | Control::Cleared) => {
                                live.since = Instant::now();
                            }
                            _ => {}
                        }
                    }
                }
                if let Some((agent, extra)) = arrival
                    && let Some(commit) = appended.commits.iter().find(|c| c.agent() == agent)
                    && let Some(live) = state.live_agents.get_mut(&agent)
                {
                    let _ = live.extras.insert(PostId::of(commit), extra);
                }
                run.live.advance(&appended.commits, state.reach());
                #[cfg(test)]
                self.note(appended.number);
                Ok(appended)
            }
            Err(AppendError::Refused(refusal)) => Err(self.refuse(&named, &refusal)),
            // Latched under this lock, so `health` refuses every later append.
            Err(AppendError::Failed(error)) => Err(self.latch(RecordingStage::Append, error)),
        }
    }

    #[cfg(test)]
    fn note(&mut self, line: u64) {
        if self.said.is_none() {
            return;
        }
        let agents = self.log.forest().iter().map(|(id, _)| {
            let control = self.log.control(id).expect("a born agent");
            let live = self.live_agent(id).is_ok();
            let recallable = if live {
                (crate::record::said(control.mail().pending(), |_| true))
                    .map(|message| message.to_string())
                    .collect()
            } else {
                Vec::new()
            };
            let said = AgentUpdate {
                live,
                recallable,
                pins: control.pins().clone(),
                selected: control.model().selected().clone(),
                vitals: (self.run.live)
                    .look(|state| state.agents.seen(id).map(|(_, vitals)| vitals)),
            };
            (id, said)
        });
        let said = RunUpdate {
            line,
            usage: self.log.spent(),
            agents: agents.collect(),
        };
        self.said.get_or_insert_default().push(said);
    }

    /// As [`Self::append`], for a decision whose fields come from the state
    /// before it, read through the builders of [`PreState`]. `agent` is the one
    /// deciding, `at` the line's time.
    pub(super) fn decide(
        &mut self,
        agent: AgentId,
        context: Option<&mut Context>,
        arrival: Option<(AgentId, PostDetail)>,
        at: u64,
        build: impl FnOnce(&PreState<'_>) -> Result<Decision, Refusal>,
    ) -> Result<Appended, Unavailable> {
        self.run.health()?;
        self.admit(&[agent])?;
        let built = build(&self.log.pre(at));
        match built {
            Ok(decision) => self.append_at(Line::Decision(decision), context, arrival, at),
            Err(refusal) => Err(self.refuse(&[agent], &refusal)),
        }
    }

    /// A refused line cuts every root it touched.
    fn refuse(&mut self, named: &[AgentId], refusal: &Refusal) -> Unavailable {
        let roots: BTreeSet<_> = named
            .iter()
            .filter_map(|&id| self.log.node(id).map(|node| node.root))
            .collect();
        let cause = Cause::Recording(RecordingFailure::Refused(refusal.to_string()));
        let failure = Arc::new(Failure::new(cause, io::ErrorKind::InvalidData));
        for root in roots {
            self.cut(root, failure.clone());
        }
        Unavailable::Failed(failure)
    }

    /// Cut `root`'s work out of the log, and cancel it.
    fn cut(&mut self, root: AgentId, why: Arc<Failure>) {
        let _ = self.cuts.entry(root).or_insert(why);
        // Removing the root's live state already cancelled its home.
        if let Some(live) = self.live_agents.get(&root) {
            live.who.home.cancel(CancelCause::Cancelled);
        }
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
        let state = self.state.as_mut().expect("a guard holds the state");
        state.stirred = Instant::now();
        state
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let torn = !self.panicking && std::thread::panicking();
        if torn {
            drop(self.latch(RecordingStage::Append, ral_core::sync::PoisonedLock.into()));
        }
        drop(self.state.take());
        if self.changed {
            self.run.notify();
        }
    }
}

/// The cause of a cut that no line records.
fn stopped(cause: Cause) -> Arc<Failure> {
    Arc::new(Failure::new(cause, io::ErrorKind::BrokenPipe))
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

#[cfg(any(test, feature = "test-util"))]
impl Run {
    /// Do `before` ahead of the next sync, which fails with it.
    pub(crate) fn before_sync(&self, before: impl FnOnce() -> io::Result<()> + Send + 'static) {
        self.lock().expect("run lock intact").before_sync = Some(Box::new(before));
    }
}

impl Run {
    /// A run over `log`, whose lines so far are durable.
    ///
    /// # Errors
    /// The deadline thread could not be started.
    pub(crate) fn new(log: Log, scope: &SessionScope) -> io::Result<Arc<Self>> {
        let deadlines = Deadlines::start()?;
        let certified = log.written();
        let dir = log.dir().clone();
        let run = Self {
            state: Mutex::new(State {
                log,
                live_agents: BTreeMap::new(),
                names: BTreeMap::new(),
                windows: 0,
                void: BTreeMap::new(),
                stirred: Instant::now(),
                cuts: BTreeMap::new(),
                certified,
                syncing: false,
                #[cfg(any(test, feature = "test-util"))]
                before_sync: None,
                #[cfg(test)]
                said: None,
            }),
            changed: Condvar::new(),
            failure: FirstFailure::default(),
            live: Live::new(certified),
            root: scope.clone(),
            dir,
            deadlines,
            #[cfg(test)]
            syncs: Mutex::default(),
            #[cfg(test)]
            notifications: AtomicU64::new(0),
            #[cfg(test)]
            waits: AtomicU64::default(),
        };
        run.failure.bind_root(scope);
        Ok(Arc::new(run))
    }

    /// Start a run in `dir`. Its start line is durable on return.
    #[cfg(test)]
    pub(crate) fn start(
        dir: &OwnDir,
        scope: &SessionScope,
        starting: Decision,
    ) -> Result<(Arc<Self>, Commit), Unavailable> {
        let mut draft = Draft::starting(dir, now_unix_ms());
        let mut commits = draft
            .push(Line::Decision(starting))
            .expect("a start line applies to the empty run");
        let recovered = draft.publish().map_err(|unwritten| {
            let (Unwritten::Untouched(error) | Unwritten::Uncertain(error)) = unwritten;
            Unavailable::Failed(Arc::new(Failure::recording(
                dir,
                RecordingStage::Append,
                &error,
            )))
        })?;
        let run = Self::new(recovered.log, scope).expect("the deadline thread starts");
        let commit = commits.pop().expect("a start line has one slice");
        run.syncs.lock_ignore_poison().push(commit.number());
        Ok((run, commit))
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
        self.latch(RecordingStage::Append, ral_core::sync::PoisonedLock.into())
    }

    /// Wake every parked owner: after a cancellation made outside the lock.
    pub(crate) fn wake(&self) {
        if let Ok(mut guard) = self.lock() {
            guard.changed = true;
        }
    }

    /// Cancel `agent`'s home and remove its live state for its owner to drop
    /// unlocked. A poisoned lock still yields it, so that whoever waits on its
    /// contents is released.
    pub(super) fn unseat(&self, agent: AgentId) -> Option<LiveAgent> {
        let mut state = self.state.lock_ignore_poison();
        let live = state.live_agents.remove(&agent)?;
        live.who.home.cancel(CancelCause::Cancelled);
        state.stirred = Instant::now();
        drop(state);
        self.wake();
        Some(live)
    }

    fn latch(&self, stage: RecordingStage, error: io::Error) -> Unavailable {
        let failure = self
            .failure
            .latch(Arc::new(Failure::recording(&self.dir, stage, &error)));
        drop(error);
        Unavailable::Failed(failure)
    }

    pub(super) fn fail(&self, stage: RecordingStage, error: io::Error) -> Unavailable {
        match self.lock() {
            Ok(mut guard) => guard.latch(stage, error),
            Err(failure) => failure,
        }
    }

    pub(crate) fn health(&self) -> Result<(), Unavailable> {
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
            let failure = Failure::recording(&self.dir, RecordingStage::Sync, &error);
            return Err(Unavailable::Failed(Arc::new(failure)));
        }
        let sync = guard.log.syncer();
        #[cfg(any(test, feature = "test-util"))]
        let before = guard.before_sync.take();
        guard.syncing = true;
        drop(guard);
        let _syncer = Syncer(self);
        #[cfg(test)]
        self.syncs.lock_ignore_poison().push(reached.commit);
        #[cfg(any(test, feature = "test-util"))]
        if let Some(before) = before {
            before().map_err(|error| self.fail(RecordingStage::Sync, error))?;
        }
        sync().map_err(|error| self.fail(RecordingStage::Sync, error))?;
        // Before anyone can act on the line being certified.
        crate::crash::certified(&self.dir, reached.commit, reached.end);
        let mut guard = self.lock()?;
        self.health()?;
        guard.certified = reached;
        self.live.advance(&[], guard.reach());
        drop(guard);
        Ok(())
    }

    /// The run log, open for reading.
    pub(crate) fn record(&self) -> io::Result<File> {
        Ok(self.dir.open(RECORD)?)
    }

    /// How far the log is written and certified, and who is open there. Of a run that is ending
    /// too, for a cancellation is made outside the lock.
    pub(crate) fn standing(&self) -> Result<(LogCursors, BTreeSet<AgentId>), Unavailable> {
        let guard = self.lock()?;
        let ids = guard.log.forest().iter().map(|(id, _)| id);
        let open = ids.filter(|&id| guard.open(id)).collect();
        Ok((guard.reach(), open))
    }

    pub(crate) fn written(&self) -> Result<Cursor, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        Ok(guard.log.written())
    }

    /// What its lines say was spent, a request without an end counted as
    /// unreported; also once the run has failed.
    pub(crate) fn usage(&self) -> Usage {
        self.state.lock_ignore_poison().log.spent()
    }

    /// Each retained helper, with its lineage.
    pub(crate) fn retained_helpers(
        &self,
    ) -> Result<Vec<(AgentId, crate::record::Lineage)>, Unavailable> {
        let guard = self.lock()?;
        self.health()?;
        Ok(guard.log.retained_helpers())
    }

    pub(crate) fn closed_at(&self, agent: AgentId) -> Option<u64> {
        let end = self.lock().ok()?.log.node(agent)?.end;
        match end {
            End::Closed(line) => Some(line),
            End::Open => None,
        }
    }

    /// Cut `root`, whatever its agents are doing.
    #[cfg(test)]
    pub(crate) fn exit_root(&self, root: AgentId, cause: Cause) {
        if let Ok(mut guard) = self.lock() {
            guard.cut(root, stopped(cause));
        }
        crate::crash::hit(crate::crash::Point::RootCut);
    }

    /// Cut `agent`'s root if the agent is still open under it.
    pub(super) fn cut_open(&self, agent: AgentId, cause: Cause) {
        if let Ok(mut guard) = self.lock()
            && guard.writable(agent)
            && let Some(root) = guard.log.node(agent).map(|node| node.root)
        {
            guard.cut(root, stopped(cause));
        }
    }

    /// End the run: it takes no further line, and every home is cancelled.
    pub(crate) fn exit_run(&self, cause: RootCause) {
        self.root.cancel(cause);
        self.wake();
    }

    /// Count `window` until what is returned drops. Once the run has ended none is let in but its
    /// `starter`, who is to hear why. Of one that comes back, nothing that it had `sent` is taken
    /// any more; `None` if it was greeted in another life.
    pub(crate) fn visit(
        self: &Arc<Self>,
        starter: bool,
        window: &Token,
        sent: Option<u64>,
    ) -> Result<Option<Visit>, Unavailable> {
        let mut guard = self.lock()?;
        if !starter {
            guard.check_running()?;
        }
        if let Some(sent) = sent {
            let Some(void) = guard.void.get_mut(window) else {
                return Ok(None);
            };
            *void = sent.max(*void);
        } else {
            let _ = guard.void.entry(window.clone()).or_default();
        }
        guard.windows += 1;
        drop(guard);
        Ok(Some(Visit(Arc::clone(self))))
    }

    /// End `run` once, for `idle`, it has had no window and nothing to do: ask `after` so long.
    pub(crate) fn dissolve_when_idle(run: Weak<Self>, idle: Duration, after: Duration) {
        let Some(deadlines) = run.upgrade().map(|run| run.deadlines) else {
            return;
        };
        deadlines
            .arm(after, move || {
                let again = run.upgrade().and_then(|run| run.dissolve_if_idle(idle));
                if let Some(again) = again {
                    Self::dissolve_when_idle(run, idle, again);
                }
            })
            .keep();
    }

    /// Dissolve if nothing has held the run for `idle`, or else say when to ask again. The test
    /// and the cut are made under one lock.
    pub(super) fn dissolve_if_idle(&self, idle: Duration) -> Option<Duration> {
        let mut guard = self.lock().ok()?;
        guard.check_running().ok()?;
        if guard.windows > 0 || guard.live_agents.values().any(|live| guard.is_busy(live)) {
            return Some(idle);
        }
        let left = idle.saturating_sub(guard.stirred.elapsed());
        if !left.is_zero() {
            return Some(left);
        }
        // A flag may be stale: its owner looks again before it can hold the run another `idle`.
        if guard.live_agents.values().any(|live| live.background) {
            for live in guard.live_agents.values_mut() {
                live.look |= live.background;
            }
            return Some(idle);
        }
        guard.end();
        None
    }

    /// End the run if no human has said anything after line `line`. The test and the cut are made
    /// under one lock, so that a message either is in time or finds the run gone.
    pub(crate) fn end_unless_said_since(&self, line: u64) {
        if let Ok(guard) = self.lock()
            && guard.log.spoken() <= line
        {
            guard.end();
        }
    }

    /// The scope every home is below; cancelled, the run has ended.
    pub(crate) fn scope(&self) -> &Scope {
        &self.root
    }

    pub(crate) fn live(&self) -> &Live {
        &self.live
    }

    /// The address of the live agent `id`.
    pub(crate) fn address(self: &Arc<Self>, id: AgentId) -> Result<AgentAddress, Unavailable> {
        let guard = self.lock()?;
        let who = Arc::clone(&guard.live_agent(id)?.who);
        drop(guard);
        Ok(AgentAddress::new(who, Arc::clone(self)))
    }

    /// The address of the live agent named `name`.
    pub(crate) fn named(self: &Arc<Self>, name: &str) -> Result<AgentAddress, Unavailable> {
        let guard = self.lock()?;
        guard.health()?;
        let id = guard.holder(name).ok_or(Unavailable::Ended)?;
        let who = Arc::clone(&guard.live_agent(id)?.who);
        drop(guard);
        Ok(AgentAddress::new(who, Arc::clone(self)))
    }

    /// `f` of every live agent, in ID order, under one lock: `f` never calls
    /// back into the bus.
    pub(crate) fn survey<T>(&self, mut f: impl FnMut(&View<'_>) -> Option<T>) -> Vec<T> {
        let Ok(guard) = self.lock() else {
            return Vec::new();
        };
        guard
            .live_agents
            .values()
            .filter_map(|live| guard.view(&live.who).ok())
            .filter(View::is_live)
            .filter_map(|view| f(&view))
            .collect()
    }

    /// The live human roots, in ID order.
    pub(crate) fn roots(self: &Arc<Self>) -> Vec<AgentAddress> {
        self.survey(|view| {
            let who = view.who();
            who.parent()
                .is_none()
                .then(|| AgentAddress::new(Arc::clone(who), Arc::clone(self)))
        })
    }

    pub(super) fn with_admission<T>(
        &self,
        agent: AgentId,
        admit: impl FnOnce() -> T,
    ) -> Result<T, Unavailable> {
        let guard = self.lock()?;
        if guard.live_agent(agent)?.attached {
            Ok(admit())
        } else {
            Err(Unavailable::Ended)
        }
    }

    pub(super) fn attach(&self, agent: AgentId) -> Result<(), Unavailable> {
        let mut guard = self.lock()?;
        let live = guard.live_agent(agent)?;
        let birth = guard
            .log
            .node(agent)
            .expect("a live agent has a node")
            .birth;
        if live.attached || birth > guard.certified.commit {
            return Err(Unavailable::Ended);
        }
        self.live.born(agent, live.who.parent_id().is_none());
        guard.live_agent_mut(agent)?.attached = true;
        drop(guard);
        Ok(())
    }

    pub(super) fn transient(&self, agent: AgentId, event: Transient) {
        if let Ok(guard) = self.lock()
            && guard.live_agent(agent).is_ok_and(|live| live.attached)
        {
            self.live.hear(agent, event);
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
}

/// Lifts [`Run::bar`] as it falls.
#[cfg(test)]
pub(crate) struct Bar(Arc<Run>, AgentId);

#[cfg(test)]
impl Drop for Bar {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock()
            && let Some(live) = guard.live_agents.get_mut(&self.1)
        {
            live.bars = false;
        }
    }
}

#[cfg(test)]
impl Run {
    /// From now on, one [`RunUpdate`] a line.
    pub(crate) fn listen(&self) {
        self.lock().expect("run lock intact").said = Some(Vec::new());
    }

    /// Takes what has been said since the last call.
    pub(crate) fn said(&self) -> Vec<RunUpdate> {
        let mut guard = self.lock().expect("run lock intact");
        guard.said.as_mut().map_or_default(std::mem::take)
    }

    /// A writer for a fixture that owns no mailbox.
    pub(crate) fn emitter(self: &Arc<Self>, agent: AgentId) -> Emitter {
        Emitter::new(Arc::clone(self), agent)
    }

    pub(crate) fn allocate(&self) -> Result<AgentId, Unavailable> {
        self.lock()?.allocate()
    }

    /// The IDs of the live agents, in order.
    pub(crate) fn living(&self) -> Vec<AgentId> {
        self.survey(|view| Some(view.who().id))
    }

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
        build: impl FnOnce(&PreState<'_>) -> Result<Decision, Refusal>,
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

    pub(super) fn waits(&self) -> u64 {
        self.waits.load(Ordering::Relaxed)
    }

    pub(super) fn notifications(&self) -> u64 {
        self.notifications.load(Ordering::Relaxed)
    }

    /// Bar everybody, as a change of folders in `agent`'s hand does. The agent must be at rest,
    /// lest its own rest lift the bar.
    pub(crate) fn bar(self: &Arc<Self>, agent: AgentId) -> Bar {
        let mut guard = self.lock().expect("run lock intact");
        guard.live_agent_mut(agent).expect("a live agent").bars = true;
        drop(guard);
        Bar(Arc::clone(self), agent)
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
