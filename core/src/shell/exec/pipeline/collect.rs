//! Collect stage events and fold outcomes in launch order. Standalone
//! commands use the same collector, with separate terminal settlement.

use super::super::command::{self, Started};
use super::super::redirect::{Left, PendingWrite, settle};
use super::group::PipelineGroup;
use super::stage::{ExternalEnd, LiveExternal, StageFrame, StageHandle, StageKind};
use crate::fact::{AuditIo, DomainFailure, IoOperation, IoSubject, LaunchFailure, Observation};
use crate::io::child::{DrainFailure, Drains};
use crate::process::domain::{Domain, Session};
#[cfg(target_os = "linux")]
use crate::process::jail::Identity;
use crate::process::{
    CancelCause, Group, GroupHandle, POLL_SLICE, Scope, ScopeId, Spawned, TEARDOWN_GRACE,
    TerminalGuard, WaitOutcome, Watch, signal_before_kill,
};
use crate::shell::runtime::{
    Break, End, Error, Escape, Mooring, Settled, Shell, Stop, UNREPORTED, Value,
};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Settlement context. Teardown applies even to stages filed before it began.
#[derive(Clone, Copy)]
struct Window<'a> {
    scope: &'a Scope,
    owned: Option<&'a GroupHandle>,
    teardown: Option<CancelCause>,
}

/// Domain cleanup failure with the session and command for a deferred notice.
type Cleanup = Result<(), (DomainFailure, &'static Session, String)>;

impl ExternalEnd {
    /// Forgive a death attributed to `sent`. Only a reader-gone cut can
    /// surface delivery or cleanup failure after forgiveness.
    fn observe(
        self,
        outcome: WaitOutcome,
        sent: Option<CancelCause>,
        abandoned: bool,
        window: Window<'_>,
        shell: &Shell,
    ) -> StageObservation {
        let Self {
            domain,
            drains,
            name,
            frame,
            denials,
        } = self;
        let (cause, cleanup, delivery) = drained(domain, drains, sent, window);
        let ending = command::ending(
            &name,
            outcome,
            cause,
            window.scope,
            denials.as_ref(),
            abandoned,
        );
        let forgive = forgives(&ending, sent, cause);
        let settled = if forgive && sent != Some(CancelCause::ReaderGone) {
            outranked(cleanup);
            Ok(())
        } else {
            let ending = if forgive { Ok(()) } else { ending };
            amend(delivered(ending, delivery, &name), cleanup)
        }
        .map_err(|broke| claimed(broke, frame.as_deref()));
        let audit = frame
            .and_then(|frame| {
                frame
                    .record
                    .end(settled.as_ref().err(), AuditIo::default(), shell)
            })
            .into_iter()
            .collect();
        StageObservation {
            end: End::settled(settled.map(|()| Value::UNIT)),
            audit,
            staged: Vec::new(),
        }
    }
}

pub(super) enum StageEnd {
    Thread {
        obs: StageObservation,
        stage: ScopeId,
    },
    External {
        end: ExternalEnd,
        outcome: WaitOutcome,
        sent: Option<CancelCause>,
        /// The run's output had lost its reader when a program holding it
        /// failed unsignalled.
        abandoned: bool,
    },
}

impl StageEnd {
    /// Attribute terminal signals using the cause in scope at settlement.
    fn settle(self, shell: &Shell, window: Window<'_>) -> StageObservation {
        match self {
            Self::Thread { obs, stage } if obs.names(&stage) => obs.forgiven(),
            Self::Thread { obs, .. } => obs,
            Self::External {
                end,
                outcome,
                sent,
                abandoned,
            } => end.observe(outcome, sent, abandoned, window, shell),
        }
    }

    /// A filed external's domain, which a teardown still kills.
    fn domain(&self) -> Option<&Domain> {
        match self {
            Self::External { end, .. } => end.domain.as_ref(),
            Self::Thread { .. } => None,
        }
    }
}

fn claimed(broke: Break, frame: Option<&StageFrame>) -> Break {
    match frame {
        Some(frame) => broke.claimed_by(|| frame.provenance.clone()),
        None => broke,
    }
}

fn forgives(
    ending: &Settled<()>,
    sent: Option<CancelCause>,
    attributed: Option<CancelCause>,
) -> bool {
    sent == attributed
        && matches!(ending, Err(Break::Escape(Escape::Stopped(stop))) if Some(stop.cause) <= sent)
}

fn delivered(ending: Settled<()>, delivery: Result<(), DrainFailure>, name: &str) -> Settled<()> {
    let (operation, subject, failure) = match delivery {
        Ok(()) => return ending,
        Err(DrainFailure::Reader) => {
            let lost = Break::stopped(CancelCause::ReaderGone, None);
            return Err(match ending {
                Err(held) => stronger(held, lost),
                Ok(()) => lost,
            });
        }
        Err(DrainFailure::Source(e)) => (IoOperation::Read, IoSubject::Pipe, e),
        Err(DrainFailure::Sink(stream, e)) => (IoOperation::Write, IoSubject::Stream(stream), e),
    };
    let error = Error::io(operation, subject, &failure).with_context(name);
    match ending {
        Ok(())
        | Err(Break::Escape(Escape::Stopped(Stop {
            cause: CancelCause::ReaderGone,
            owner: Some(_),
            ..
        }))) => Err(error.into()),
        Err(Break::Error(program)) => Err(program.with_context(error).into()),
        halted @ Err(Break::Escape(_)) => halted,
    }
}

/// Cleanup failure replaces success or a program error, retaining the error
/// as context. An exit or stop takes precedence and queues a cleanup notice.
fn amend(ending: Settled<()>, cleanup: Cleanup) -> Settled<()> {
    let Err((failure, session, command)) = cleanup else {
        return ending;
    };
    let failed = |failure| crate::process::launch::refused(LaunchFailure::Domain(failure));
    match ending {
        Ok(()) => Err(failed(failure).into()),
        Err(Break::Error(program)) => Err(failed(failure)
            .with_context(&program)
            .with_hints(program.hints().iter().cloned())
            .into()),
        halted @ Err(Break::Escape(_)) => {
            session.queue_cleanup_failure(command, failure);
            halted
        }
    }
}

/// A cleanup failure under a stop this collector sent and consumes reaches
/// the session's notices.
fn outranked(cleanup: Cleanup) {
    if let Err((failure, session, command)) = cleanup {
        session.queue_cleanup_failure(command, failure);
    }
}

/// Kill a cancelled domain before joining its pumps: surviving members may
/// hold pipe ends. Without cancellation, release an empty domain or adopt a
/// populated one with its pumps. A sent cut and a teardown need only finite
/// delivery; cancellation during an EOF join kills the owned group.
fn drained(
    domain: Option<Domain>,
    drains: Drains,
    sent: Option<CancelCause>,
    Window {
        scope,
        owned,
        teardown,
    }: Window<'_>,
) -> (Option<CancelCause>, Cleanup, Result<(), DrainFailure>) {
    let join = |drains: Drains| {
        // A cause on the scope cuts the join by itself.
        if sent == Some(CancelCause::ReaderGone) || (teardown.is_some() && scope.cause().is_none())
        {
            drains.finish_cut()
        } else {
            drains.join_under(scope, || owned.into_iter().for_each(GroupHandle::kill))
        }
    };
    let in_force = sent.is_some() || teardown.is_some() || scope.cause().is_some();
    let (cleanup, delivery) = if let Some(domain) = domain {
        let (session, command) = (domain.session(), domain.command().to_owned());
        let (cleanup, delivery) = disposed(domain, in_force, drains, join);
        (
            cleanup.map_err(|failure| (failure, session, command)),
            delivery,
        )
    } else {
        (Ok(()), join(drains))
    };
    let cause = sent.max(scope.cause().filter(|c| *c != CancelCause::ReaderGone));
    (cause, cleanup, delivery)
}

/// Hand off pumps when survivors may remain. Resolve the domain before
/// propagating a hand-off panic. Root's survivors are killed, never adopted.
#[cfg(target_os = "linux")]
fn disposed(
    domain: Domain,
    in_force: bool,
    drains: Drains,
    join: impl FnOnce(Drains) -> Result<(), DrainFailure>,
) -> (Result<(), DomainFailure>, Result<(), DrainFailure>) {
    let kill = in_force || domain.identity() == Identity::Root;
    let (cleanup, delivery) = if kill {
        match domain.finish(TEARDOWN_GRACE) {
            Ok(()) => return (Ok(()), join(drains)),
            failed => (failed, drains.hand_off().1),
        }
    } else {
        match domain.populated() {
            Ok(false) => return (domain.release(), join(drains)),
            observed => {
                let (held, delivery) = drains.hand_off();
                let adopted = domain.adopt(held);
                (observed.and(adopted), delivery)
            }
        }
    };
    (
        cleanup,
        delivery.unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
    )
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::needless_pass_by_value, reason = "uninhabited: no body runs")]
fn disposed(
    domain: Domain,
    _: bool,
    _: Drains,
    _: impl FnOnce(Drains) -> Result<(), DrainFailure>,
) -> (Result<(), DomainFailure>, Result<(), DrainFailure>) {
    match domain {}
}

enum Address<'a> {
    Group(&'a GroupHandle),
    Pid(&'a Watch),
}

impl Address<'_> {
    /// Resume the group after signalling so stopped members can act on it.
    #[cfg(unix)]
    fn signal(&self, signal: crate::process::Signal) {
        for signal in [signal, crate::process::Signal::new(libc::SIGCONT)] {
            match self {
                Self::Group(group) => group.signal(signal),
                Self::Pid(watch) => watch.signal(signal),
            }
        }
    }

    /// Ctrl-Break can target a console group, not a PID. Kill PID targets directly.
    #[cfg(windows)]
    fn signal(&self, _: crate::process::Signal) {
        match self {
            Self::Group(group) => group.interrupt(),
            Self::Pid(watch) => watch.kill(),
        }
    }

    fn kill(&self) {
        match self {
            Self::Group(group) => group.kill(),
            Self::Pid(watch) => watch.kill(),
        }
    }
}

pub(super) enum Event {
    /// An external's raw exit, from the reaper.
    Ended(usize, WaitOutcome),
    /// A thread stage's report, including fallback from [`SettleOnDrop`].
    Returned(usize, StageObservation),
    /// A write past the sentinel's buffer snapshot on an abandoned edge.
    Wrote(usize),
    /// A scope cause stronger than the current teardown cause.
    Cancelled(CancelCause),
    /// An abandoned edge got no sentinel, so its writer may block for ever.
    Refused(std::io::Error),
    /// Unexpected anchor death triggers teardown unless it is already underway.
    #[cfg(unix)]
    AnchorDied,
}

/// A stage's address on the collector's channel.
#[derive(Clone)]
pub(super) struct StageSender {
    pub(super) ix: usize,
    pub(super) tx: Sender<Event>,
}

impl StageSender {
    /// A closed channel means the collector is already gone.
    pub(super) fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    /// Register the exit event with the reaper. A group handle can keep its
    /// leader unreaped after the stage is filed.
    pub(super) fn watch(&self, child: crate::process::ChildHandle) -> Arc<Watch> {
        let ix = self.ix;
        Arc::new(child.into_watch(self.tx.clone(), move |o| Event::Ended(ix, o)))
    }
}

/// Drop posts a panic report if [`Self::send`] did not report the outcome.
/// Other producers may still hold the channel open.
pub(super) struct SettleOnDrop(Option<StageSender>);

impl SettleOnDrop {
    pub(super) fn new(sender: StageSender) -> Self {
        Self(Some(sender))
    }

    pub(super) fn send(mut self, obs: StageObservation) {
        if let Some(sender) = self.0.take() {
            sender.send(Event::Returned(sender.ix, obs));
        }
    }
}

impl Drop for SettleOnDrop {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            sender.send(Event::Returned(sender.ix, StageObservation::unreported()));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    KillStage(usize),
    CancelAll { cause: CancelCause },
}

/// A stage's ending and audit trail.
pub(super) struct StageObservation {
    pub(super) end: End,
    pub(super) audit: Vec<Observation>,
    /// What its last act staged, for the pipeline to settle.
    pub(super) staged: Vec<PendingWrite>,
}

impl StageObservation {
    #[cfg(test)]
    pub(super) fn ok() -> Self {
        Self {
            end: End::Ok(Value::UNIT),
            audit: Vec::new(),
            staged: Vec::new(),
        }
    }

    fn unreported() -> Self {
        Self {
            end: End::unreported(),
            audit: Vec::new(),
            staged: Vec::new(),
        }
    }

    /// The collector owns stops that name the stage's scope.
    fn names(&self, stage: &ScopeId) -> bool {
        matches!(
            &self.end,
            End::Stopped(Stop { owner: Some(owner), .. }) if owner == stage
        )
    }

    /// Start teardown for a panic, an exit, or a stop that does not name the
    /// stage.
    fn tears_down_for(&self, stage: &ScopeId) -> Option<CancelCause> {
        match &self.end {
            End::Panic(_) => Some(CancelCause::Aborted),
            End::Exited(_) => Some(CancelCause::Cancelled),
            End::Stopped(Stop { cause, .. }) if !self.names(stage) => Some(*cause),
            _ => None,
        }
    }

    /// Consume a stage-owned stop but retain what it observed and staged.
    pub(super) fn forgiven(self) -> Self {
        Self {
            end: End::Ok(Value::UNIT),
            ..self
        }
    }
}

/// Rank by [`Break::rank`], breaking ties in launch order.
fn stronger(held: Break, new: Break) -> Break {
    if new.rank() > held.rank() { new } else { held }
}

pub(super) struct CollectState {
    stages: Vec<Option<StageHandle>>,
    observed: Vec<Option<StageEnd>>,
    /// The collector's process group determines whether it must signal.
    group: Group,
    /// Whole-group signal target. Without this handle, address external
    /// stages by PID when delivery is owed.
    owned: Option<GroupHandle>,
    /// Restores the terminal, and knows what its keys sent the group.
    terminal: TerminalGuard,
    rx: Receiver<Event>,
    scope: Scope,
    cleanup_grace: Duration,
    /// The strongest cause already applied to live stages.
    teardown: Option<CancelCause>,
    /// Why the collector ended the pipeline itself.
    refused: Option<Break>,
}

impl CollectState {
    pub(super) fn new(
        rx: Receiver<Event>,
        group: &PipelineGroup,
        terminal: TerminalGuard,
        scope: Scope,
        mooring: &Mooring,
    ) -> Self {
        Self {
            stages: Vec::new(),
            observed: Vec::new(),
            group: group.group(),
            owned: group.owned(),
            terminal,
            rx,
            scope,
            cleanup_grace: mooring.cleanup_grace,
            teardown: None,
            refused: None,
        }
    }

    /// Collect a standalone child in its launch group without thread cleanup grace.
    pub(super) fn lone(started: Started, shell: &Shell) -> Self {
        let group = started.spawned.group.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let sender = StageSender { ix: 0, tx };
        let run_output = shell.io.stdout.is_stdout() || shell.io.stderr.is_stdout();
        let mut stage = started.register(&sender, None, run_output);
        let terminal = std::mem::take(&mut stage.terminal);
        // A lone leader's zombie pins its group through settlement. In a stage it
        // is a payload like the stage's own.
        let owned = (matches!(group, Group::Owns) && shell.local.stage.is_none())
            .then(|| stage.payload.take())
            .flatten();
        let mut state = Self {
            stages: Vec::new(),
            observed: Vec::new(),
            group,
            owned,
            terminal,
            rx,
            scope: shell.scope.clone(),
            cleanup_grace: Duration::ZERO,
            teardown: None,
            refused: None,
        };
        state.push(StageHandle::new(StageKind::External(stage), None, sender));
        state
    }

    #[cfg(test)]
    pub(super) fn for_step_test() -> (Self, Sender<Event>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let state = Self {
            stages: Vec::new(),
            observed: Vec::new(),
            group: Group::Shares,
            owned: None,
            terminal: TerminalGuard::default(),
            rx,
            scope: Scope::clone(&crate::process::SessionScope::default().child()),
            cleanup_grace: Duration::ZERO,
            teardown: None,
            refused: None,
        };
        (state, tx)
    }

    pub(super) fn push(&mut self, handle: StageHandle) {
        self.stages.push(Some(handle));
        self.observed.push(None);
    }

    fn live(&self) -> bool {
        self.stages.iter().any(Option::is_some)
    }

    fn live_threads(&self) -> impl Iterator<Item = &super::thread::ThreadStage> {
        self.stages.iter().flatten().filter_map(StageHandle::thread)
    }

    fn threads_live(&self) -> bool {
        self.live_threads().next().is_some()
    }

    /// Sweep abandoned edges before waiting. Check the deadline and scope
    /// between receive slices; report causes stronger than `teardown`. A
    /// teardown's waits are bounded and end in a kill, so it needs no sentinel.
    fn recv(&self, deadline: Option<Instant>) -> Option<Event> {
        if let Err(why) = self.sweep_edges()
            && self.teardown.is_none()
        {
            return Some(Event::Refused(why));
        }
        loop {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return None;
            }
            if let Some(cause) = self.scope.cause()
                && self.teardown.is_none_or(|t| cause > t)
            {
                return Some(Event::Cancelled(cause));
            }
            #[cfg(windows)]
            self.live_threads()
                .for_each(super::thread::ThreadStage::interrupt);
            let slice = deadline.map_or(POLL_SLICE, |d| {
                d.saturating_duration_since(Instant::now()).min(POLL_SLICE)
            });
            match self.rx.recv_timeout(slice) {
                Ok(ev) => return Some(ev),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// File a stage's end, and return the teardown it calls for.
    fn file(&mut self, ix: usize, end: impl FnOnce(StageHandle) -> StageEnd) -> Option<Effect> {
        let handle = self.stages[ix]
            .take()
            .expect("a stage's own end arrives once, for a live stage");
        let end = end(handle);
        let cause = match &end {
            // The stop of a ral stage's own write there, which ends the others too.
            StageEnd::External { abandoned, .. } => {
                (*abandoned && self.live()).then_some(CancelCause::ReaderGone)
            }
            StageEnd::Thread { obs, stage } => obs.tears_down_for(stage),
        };
        self.observed[ix] = Some(end);
        cause.map(|cause| Effect::CancelAll { cause })
    }

    /// Find live writers whose consumer ended or never launched. Filed
    /// writers keep their outcome; the final stage has no outbound edge.
    fn abandoned(&self) -> impl Iterator<Item = usize> {
        let live = |ix: usize| matches!(self.stages.get(ix), Some(Some(_)));
        (0..self.stages.len()).filter(move |&ix| live(ix) && !live(ix + 1))
    }

    /// Start sentinels on abandoned edges. During teardown they drain without
    /// marking the edges dead.
    fn sweep_edges(&self) -> std::io::Result<()> {
        let cut = self.teardown.is_none();
        self.abandoned()
            .filter_map(|ix| self.stages[ix].as_ref())
            .map(|writer| writer.listen(cut))
            .fold(Ok(()), Result::and)
    }

    fn run(&mut self, effect: Effect) {
        match effect {
            Effect::KillStage(ix) => {
                if let Some(handle) = self.stages[ix].as_mut() {
                    handle.cut();
                }
            }
            Effect::CancelAll { cause } => self.cancel_all(cause),
        }
    }

    /// Fold events until every stage is observed.
    pub(super) fn drive(&mut self) {
        while self.live() {
            let Some(ev) = self.recv(None) else { return };
            if let Some(effect) = step(self, ev) {
                self.run(effect);
            }
        }
    }

    /// Raise the cause on every live stage before waiting on any of them.
    fn escalate(&mut self, cause: CancelCause) -> bool {
        if self.teardown.is_some_and(|t| t >= cause) {
            return false;
        }
        self.teardown = Some(cause);
        for handle in self.stages.iter_mut().flatten() {
            handle.cancel(cause);
        }
        true
    }

    /// Escalate on panic or a stronger cause. Send a new grace signal only if
    /// it differs from the previous one. `Aborted` ends bounded waits; ignore
    /// edge cuts during teardown.
    fn drain_while(&mut self, deadline: Option<Instant>, more: fn(&Self) -> bool) {
        let done = |s: &Self| deadline.is_some() && s.teardown == Some(CancelCause::Aborted);
        while more(self) && !done(self) {
            let Some(ev) = self.recv(deadline) else {
                return;
            };
            let sent = self.teardown.and_then(signal_before_kill);
            if let Some(Effect::CancelAll { cause }) = step(self, ev)
                && self.escalate(cause)
                && signal_before_kill(cause) != sent
            {
                self.send_grace_signal(cause);
            }
        }
    }

    fn drain_until(&mut self, deadline: Instant) {
        self.drain_while(Some(deadline), Self::live);
    }

    fn drain_threads_until(&mut self, deadline: Instant) {
        self.drain_while(Some(deadline), Self::threads_live);
    }

    fn drain(&mut self) {
        self.drain_while(None, Self::live);
    }

    fn live_externals(&self) -> impl Iterator<Item = &LiveExternal> {
        self.stages
            .iter()
            .flatten()
            .filter_map(StageHandle::external)
    }

    /// Whether `child` has left the group it was placed in, and so hears
    /// nothing sent there. Nothing leaves a Windows job.
    #[cfg_attr(windows, allow(unused_variables, clippy::unused_self))]
    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::match_wildcard_for_single_variants)
    )]
    fn strayed(&self, child: &Watch) -> bool {
        #[cfg(unix)]
        {
            let placed = match &self.group {
                Group::Joins(membership) => Some(membership.group().as_pid()),
                Group::Shares => Some(rustix::process::getpgrp()),
                _ => (self.owned.as_ref())
                    .and_then(GroupHandle::label)
                    .map(crate::process::Pgid::as_pid),
            };
            child.group_now() != placed
        }
        #[cfg(windows)]
        false
    }

    /// Every payload group in a separate session, and by PID the externals that
    /// strayed. With `own`, also the owned group, or by PID all the externals
    /// without one. The group comes first: who is not in it by then has left it.
    fn addresses(&self, own: bool) -> impl Iterator<Item = Address<'_>> {
        let group = self.owned.as_ref().filter(|_| own).map(Address::Group);
        let by_pid = own && self.owned.is_none();
        let stages = self
            .live_externals()
            .filter_map(move |external| match &external.payload {
                Some(payload) => Some(Address::Group(payload)),
                None => (by_pid || self.strayed(&external.watch))
                    .then_some(Address::Pid(&external.watch)),
            });
        group.into_iter().chain(stages)
    }

    /// Kill live stages and every command domain, a filed stage's included.
    fn kill_live(&self) {
        for address in self.addresses(true) {
            address.kill();
        }
        let live = self
            .live_externals()
            .filter_map(|external| external.end.domain.as_ref());
        let filed = self.observed.iter().flatten().filter_map(StageEnd::domain);
        for domain in live.chain(filed) {
            // Settlement finishes domain cleanup and reports failures.
            let _ = domain.kill();
        }
    }

    /// Skip duplicate delivery to the main group; wrapped payloads still
    /// need the signal. Return whether the cause has a grace signal.
    fn send_grace_signal(&self, cause: CancelCause) -> bool {
        let Some(signal) = signal_before_kill(cause) else {
            return false;
        };
        let own = self.terminal.reported_cause() < Some(cause) && self.group.must_signal(cause);
        for address in self.addresses(own) {
            address.signal(signal);
        }
        true
    }

    /// Cancel the stages, send any owed grace signals, then kill and drain.
    /// `Aborted` skips grace waits. Pump joins happen after the kill, not when
    /// a stage is filed: a surviving descendant may still hold a pipe end.
    pub(super) fn cancel_all(&mut self, cause: CancelCause) {
        if !self.escalate(cause) {
            return;
        }
        if self.send_grace_signal(cause) {
            self.drain_until(Instant::now() + TEARDOWN_GRACE);
        }
        // Give shielded cleanup time before killing children in the group.
        if self.teardown < Some(CancelCause::Aborted) {
            self.drain_threads_until(Instant::now() + self.cleanup_grace);
        }
        self.kill_live();
        self.drain();
    }

    /// Roll back under the active scope cause, or `Cancelled` if none is active.
    pub(super) fn roll_back(&mut self) {
        // The owned handle pins the group even if the first launch fails
        // before registering a child and leaves descendants behind.
        self.cancel_all(self.scope.cause().unwrap_or(CancelCause::Cancelled));
    }

    /// Reclaim the terminal before joining drains, once no stage remains live.
    pub(super) fn vacate(&mut self) {
        if !self.live() {
            std::mem::take(&mut self.terminal).reclaim(None);
        }
    }

    /// Merge audit records and rank outcomes: first why a stage never started,
    /// which an error made by the teardown must not hide, then launch order.
    /// Then settle by the verdict what the stages staged.
    pub(super) fn fold(
        mut self,
        unstarted: Option<Break>,
        left: Left<'_>,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Value> {
        let observed = std::mem::take(&mut self.observed);
        let mut verdict = unstarted.or_else(|| self.refused.take());
        let mut panic: Option<String> = None;
        let mut last = Value::UNIT;
        let mut writes = Vec::new();
        for end in observed {
            // Thread stages already published their facts.
            let surface = matches!(&end, Some(StageEnd::External { .. })).then_some(mooring);
            let StageObservation { end, audit, staged } = match end {
                Some(end) => end.settle(shell, self.window()),
                None => StageObservation::unreported(),
            };
            writes.extend(staged);
            for observation in audit {
                shell.observe_stamped(surface, observation);
            }
            match end {
                End::Panic(text) => {
                    panic.get_or_insert(text);
                }
                ending => match ending.into_settled() {
                    Err(br) => {
                        verdict = Some(match verdict {
                            Some(held) => stronger(held, br),
                            None => br,
                        });
                    }
                    Ok(v) => last = v,
                },
            }
        }
        if let Some(text) = panic {
            std::panic::resume_unwind(Box::new(text));
        }
        if let Some(cause) = self.teardown {
            // A stage's recorded break takes precedence over teardown.
            let owner = self
                .scope
                .in_force()
                .filter(|c| c.cause == cause)
                .map(|c| c.owner);
            verdict = verdict.or_else(|| Some(Break::stopped(cause, owner)));
        }
        settle(
            writes,
            verdict.map_or(Ok(last), Err),
            left,
            Some(mooring),
            shell,
        )
    }

    /// Reclaim the terminal and attribute the child's death before settling
    /// its domain and drains. Keep the process-group handle until the drains settle.
    pub(super) fn settle_lone(mut self) -> Settled<()> {
        let Some(Some(StageEnd::External {
            end,
            outcome,
            sent,
            abandoned,
        })) = self.observed.pop()
        else {
            std::panic::resume_unwind(Box::new(UNREPORTED.to_owned()));
        };
        std::mem::take(&mut self.terminal).reclaim(outcome.death());
        // The key is told only now. As for a pipeline, what the command left ends.
        if outcome.death().is_some() && self.scope.is_cancelled() {
            self.owned.iter().for_each(GroupHandle::kill);
        }
        let ExternalEnd {
            domain,
            drains,
            name,
            denials,
            ..
        } = end;
        let (cause, cleanup, delivery) = drained(domain, drains, sent, self.window());
        drop(self.owned.take());
        let ending = command::ending(
            &name,
            outcome,
            cause,
            &self.scope,
            denials.as_ref(),
            abandoned,
        );
        amend(delivered(ending, delivery, &name), cleanup)
    }

    fn window(&self) -> Window<'_> {
        Window {
            scope: &self.scope,
            owned: self.owned.as_ref(),
            teardown: self.teardown,
        }
    }
}

impl Started {
    /// Register with the reaper.
    pub(super) fn register(
        self,
        sender: &StageSender,
        frame: Option<Box<StageFrame>>,
        run_output: bool,
    ) -> LiveExternal {
        let Self {
            shown,
            spawned:
                Spawned {
                    child,
                    group,
                    domain,
                    terminal,
                },
            denials,
            drains,
        } = self;
        let watch = sender.watch(child);
        let payload = match group {
            #[cfg(unix)]
            Group::Owns => Some(GroupHandle::led_by(Arc::clone(&watch))),
            #[cfg(windows)]
            Group::Owns => watch.group(),
            #[cfg(target_os = "linux")]
            Group::Wrapped(payload) => Some(payload),
            Group::Joins(_) | Group::Shares => None,
        };
        LiveExternal {
            watch,
            payload,
            terminal,
            run_output,
            end: ExternalEnd {
                domain,
                drains,
                name: shown,
                frame,
                denials,
            },
        }
    }

    /// Collect the child and reclaim the terminal before settling its domain and pumps.
    pub(crate) fn collect(self, shell: &Shell) -> Settled<()> {
        let mut collect = CollectState::lone(self, shell);
        collect.drive();
        #[cfg(windows)]
        if let Some(job) = &collect.owned {
            super::group::drain_job(job, &shell.scope);
        }
        collect.settle_lone()
    }
}

/// Read a standalone child's exit and sent cause before settlement.
#[cfg(all(test, unix))]
pub(crate) fn lone_end(
    spawned: Spawned<Group>,
    shell: &Shell,
) -> (WaitOutcome, Option<CancelCause>) {
    let started = Started {
        shown: "test".into(),
        spawned,
        denials: None,
        drains: crate::io::child::Drains::default(),
    };
    let mut lone = CollectState::lone(started, shell);
    lone.drive();
    match lone.observed.pop().flatten() {
        Some(StageEnd::External { outcome, sent, .. }) => (outcome, sent),
        _ => panic!("a lone collector files its one external"),
    }
}

/// Settle a process test's launch through the production terminal-return boundary.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn collect_spawned(spawned: Spawned<Group>, shell: &Shell) -> Settled<()> {
    Started {
        shown: "test".into(),
        spawned,
        denials: None,
        drains: crate::io::child::Drains::default(),
    }
    .collect(shell)
}

/// File terminal events. Return kill and teardown requests to the caller.
pub(super) fn step(state: &mut CollectState, ev: Event) -> Option<Effect> {
    match ev {
        Event::Ended(ix, outcome) => state.file(ix, |h| h.file_external_end(outcome)),
        Event::Returned(ix, obs) => state.file(ix, |h| h.file_thread_end(obs)),
        Event::Wrote(ix) => state.stages[ix].is_some().then_some(Effect::KillStage(ix)),
        Event::Cancelled(cause) => Some(Effect::CancelAll { cause }),
        Event::Refused(why) => {
            let subject = IoSubject::Thread("pipeline sentinel".into());
            state.refused = Some(Error::io(IoOperation::StartThread, subject, &why).into());
            Some(Effect::CancelAll {
                cause: CancelCause::Cancelled,
            })
        }
        #[cfg(unix)]
        Event::AnchorDied => state.teardown.is_none().then_some(Effect::CancelAll {
            cause: CancelCause::Terminated,
        }),
    }
}

impl Drop for CollectState {
    /// Cancel all live stages before field drops join their threads, so
    /// cleanup grace runs concurrently. Kill without joining pumps: a
    /// surviving descendant may still hold a pipe end.
    fn drop(&mut self) {
        if self.live() {
            self.escalate(CancelCause::Terminated);
            self.kill_live();
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod delivery_tests;

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod teardown_tests;
