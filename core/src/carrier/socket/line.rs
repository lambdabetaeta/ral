//! The front end's half of a connection. A reader and a writer thread serve the socket, so that
//! nobody else ever waits on it: every other wait is on the one lock and bell here, and can end.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::carrier::{Disconnect, WaitError};
use crate::fact::{ConnectionClosed, ConnectionFailure, ConnectionOperation};
use crate::process::{CancelCause, FirstFailure, POLL_SLICE, Scope, ScopeNode, SessionScope};
use crate::protocol::channel::{self, Liveness};
use crate::protocol::frame::{Encoded, encode};
use crate::protocol::{DispatchId, EnquiryId, Event, Frame};
use crate::shell::runtime::SurfaceSink;
use crate::sync::{CondvarExt as _, LockExt as _};

/// How many bytes of events wait for whoever asked: these, or one event of any size.
pub(super) const ROOM: usize = 64 * 1024 * 1024;

/// The intervals without a byte after which an engine is silent: a ping went out in the first,
/// and its answer had all of the next.
const SILENT: u32 = 2;

/// A frame that cannot be too large.
pub(in crate::carrier) fn small(frame: Frame) -> Encoded {
    let kind = frame.kind();
    encode(frame)
        .unwrap_or_else(|e| unreachable!("a {} frame: {}", kind.to_string(), e.to_string()))
}

/// How it stands with the engine, as far as its link tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hearing {
    Heard,
    Silent,
    /// The link has ended, unasked.
    Ended,
}

impl Hearing {
    pub(super) const fn of(silent: bool) -> Self {
        if silent { Self::Silent } else { Self::Heard }
    }
}

type Watch = Box<dyn Fn(Hearing) + Send + Sync>;

/// The transport owns it. Its threads end with the connection, and other holders are weak.
pub(in crate::carrier) struct Line {
    state: Mutex<State>,
    bell: Condvar,
    /// Shut without the lock.
    socket: channel::Channel,
    disconnected: Arc<FirstFailure<Disconnect>>,
    pub(super) liveness: Liveness,
    /// How many intervals the reader has waited since the last byte.
    quiet: AtomicU32,
    /// None once it was told of the end, or the transport is dropped.
    pub(super) watch: Mutex<Option<Watch>>,
}

pub(super) struct State {
    pub(super) session: Session,
    /// Frames for the writer.
    outbox: VecDeque<Encoded>,
    /// The request whose last event has not been taken: the engine is busy with it.
    asked: Option<OpenRequest>,
    /// Each stops what answers a worker.
    asking: HashMap<EnquiryId, ScopeNode>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Session {
    /// Nothing was said, so nothing is owed.
    New,
    Opening,
    Attached,
    Ended,
}

struct OpenRequest {
    id: DispatchId,
    /// None once it is given up: what still comes of it is dropped.
    events: Option<Events>,
    /// Above whatever answers the run or its stages.
    scope: ScopeNode,
    /// Who hears what a run surfaces; a probe has nobody.
    listener: Option<SurfaceSink>,
}

/// Events, each with its size in bytes, and the sum.
#[derive(Default)]
struct Events {
    queue: VecDeque<(Event, usize)>,
    held: usize,
}

/// Whether nothing more comes of a request after `event`.
const fn is_last(event: &Event) -> bool {
    match event {
        Event::Report(_) | Event::Reading(_) => true,
        Event::Surface(_) | Event::Enquiry { .. } => false,
    }
}

impl State {
    fn asked(&mut self, id: DispatchId) -> Option<&mut OpenRequest> {
        self.asked.as_mut().filter(|asked| asked.id == id)
    }

    fn next_event(&mut self) -> Option<Event> {
        let events = self.asked.as_mut()?.events.as_mut()?;
        let (event, size) = events.queue.pop_front()?;
        events.held -= size;
        if is_last(&event) {
            self.asked = None;
        }
        Some(event)
    }

    /// Drop what has come of request `id`, and what will.
    fn give_up(&mut self, id: DispatchId) {
        let events = self.asked(id).and_then(|asked| asked.events.take());
        if events.is_some_and(|events| events.queue.iter().any(|(event, _)| is_last(event))) {
            self.asked = None;
        }
    }
}

impl Line {
    pub(super) fn new(
        socket: channel::Channel,
        disconnected: Arc<FirstFailure<Disconnect>>,
        liveness: Liveness,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                session: Session::New,
                outbox: VecDeque::new(),
                asked: None,
                asking: HashMap::new(),
            }),
            bell: Condvar::new(),
            socket,
            disconnected,
            liveness,
            quiet: AtomicU32::new(0),
            watch: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock_ignore_poison()
    }

    pub(super) fn session(&self) -> Session {
        self.lock().session
    }

    /// Send the attach, on which the engine is held to the liveness.
    pub(super) fn open(&self, attach: Encoded) {
        let mut state = self.lock();
        state.session = Session::Opening;
        state.outbox.push_back(attach);
        drop(state);
        self.bell.notify_all();
    }

    pub(super) fn enter(&self, session: Session) {
        self.lock().session = session;
        self.bell.notify_all();
    }

    /// Hand `frame` to the writer. What it cannot write disconnects.
    pub(in crate::carrier) fn send(&self, frame: Encoded) {
        self.post(&mut self.lock(), frame);
    }

    fn post(&self, state: &mut State, frame: Encoded) {
        state.outbox.push_back(frame);
        self.bell.notify_all();
    }

    /// The engine is to hear of a stop before the error that it made of an answer.
    fn post_answer(&self, state: &mut State, answer: Encoded) {
        let asked = (state.asked.as_ref()).map(|asked| (asked.id, asked.scope.cause()));
        if let Some((dispatch, Some(cause))) = asked {
            self.post(state, small(Frame::Strike { dispatch, cause }));
        }
        self.post(state, answer);
    }

    /// Latch `cause`, first cause winning, and shut the socket: the engine reads EOF and every
    /// wait here ends.
    pub(super) fn disconnect(&self, cause: Disconnect) -> Disconnect {
        let standing = self.disconnected.latch(cause);
        self.socket.shutdown();
        // Whoever looked before the latch is on the bell once the lock is free.
        let state = self.lock();
        let run = state.asked.iter().map(|asked| &asked.scope);
        (run.chain(state.asking.values())).for_each(|scope| scope.cancel(CancelCause::Cancelled));
        drop(state);
        self.bell.notify_all();
        standing
    }

    // ── The reader's side ─────────────────────────────────────────────

    /// The reader has waited one interval: whether anything `came`.
    pub(super) fn heard(&self, came: bool) {
        let quiet = if came {
            0
        } else if self.session() == Session::New {
            return;
        } else {
            self.quiet.load(Ordering::Relaxed) + 1
        };
        // Before the count, so that whoever sees that count sees the loss too.
        if quiet >= self.liveness.probes() {
            let deadline = self.liveness.deadline;
            self.disconnect(Disconnect::Lost(ConnectionFailure::Silent(deadline)));
        }
        let before = self.quiet.swap(quiet, Ordering::AcqRel);
        if (before >= SILENT) != (quiet >= SILENT)
            && let Some(watch) = &*self.watch.lock_ignore_poison()
        {
            watch(Hearing::of(quiet >= SILENT));
        }
    }

    /// The link has ended unasked: the last that its watcher hears.
    pub(super) fn lose(&self, cause: Disconnect) {
        self.disconnect(cause);
        // Under the lock, for which a drop of the transport waits.
        let mut watching = self.watch.lock_ignore_poison();
        if let Some(watch) = watching.take() {
            watch(Hearing::Ended);
        }
        drop(watching);
    }

    /// Queue an event for whoever waits for it, once there is room; drop one that nobody does.
    pub(super) fn deliver(&self, id: DispatchId, event: Event, size: usize) {
        let mut state = self.lock();
        // Told at once by whoever first holds it, before the next frame is read, and unlocked.
        if let Event::Surface(value) = event {
            let heard = (state.asked(id))
                .filter(|asked| asked.events.is_some())
                .and_then(|asked| Some((asked.listener.clone()?, asked.scope.clone())));
            drop(state);
            if let Some((listener, scope)) = heard {
                listener.emit(value, &scope);
            }
            return;
        }
        let is_full = |state: &mut State| {
            let events = state.asked(id).and_then(|asked| asked.events.as_ref());
            events.is_some_and(|events| !events.queue.is_empty() && events.held + size > ROOM)
        };
        while is_full(&mut state) && self.disconnected.cause().is_none() {
            state = self.bell.wait_ignore_poison(state);
        }
        if let Some(asked) = state.asked(id) {
            if let Some(events) = &mut asked.events {
                events.held += size;
                events.queue.push_back((event, size));
            } else if is_last(&event) {
                state.asked = None;
            }
        }
        drop(state);
        self.bell.notify_all();
    }

    /// Open a worker's enquiry, unless the connection or the run it lies in is over.
    pub(super) fn open_enquiry(&self, id: EnquiryId, run: Option<DispatchId>) -> Option<ScopeNode> {
        let mut state = self.lock();
        let over = self.disconnected.cause().is_some() || state.session == Session::Ended;
        let scope = match run {
            _ if over => return None,
            None => SessionScope::default().child(),
            Some(run) => state.asked(run)?.scope.child(),
        };
        state.asking.insert(id, scope.clone());
        drop(state);
        Some(scope)
    }

    /// Answer a worker, and take its enquiry out under the same lock.
    pub(super) fn settle(&self, id: EnquiryId, answer: Encoded) {
        let mut state = self.lock();
        state.asking.remove(&id);
        self.post_answer(&mut state, answer);
        drop(state);
    }

    /// The worker that asked `id` waits no more.
    pub(super) fn withdraw(&self, id: EnquiryId) {
        if let Some(scope) = self.lock().asking.get(&id) {
            scope.cancel(CancelCause::Cancelled);
        }
    }

    /// Disconnect, and return once nothing answers a worker.
    pub(super) fn close(&self) {
        let closed = ConnectionFailure::Closed(ConnectionClosed::TransportDropped);
        self.disconnect(Disconnect::Lost(closed));
        let mut state = self.lock();
        while !state.asking.is_empty() {
            state = self.bell.wait_ignore_poison(state);
        }
        drop(state);
    }

    /// How many bytes of events wait.
    #[cfg(all(test, unix))]
    pub(super) fn held(&self) -> usize {
        (self.lock().asked.as_ref())
            .and_then(|asked| asked.events.as_ref())
            .map_or(0, |events| events.held)
    }

    // ── The writer's side ─────────────────────────────────────────────

    /// Write what is sent, and a ping every interval, until the connection ends.
    pub(super) fn write_to(&self, mut channel: channel::Channel) {
        let (mut due, mut seq) = (Instant::now(), 0);
        while let Some(frame) = self.next_frame(&mut due, &mut seq) {
            if let Err(e) = channel.put(&frame) {
                self.disconnect(Disconnect::Lost(ConnectionFailure::Closed(
                    ConnectionClosed::Io {
                        operation: ConnectionOperation::Write,
                        cause: crate::io::failure(&e),
                    },
                )));
            }
        }
    }

    fn next_frame(&self, due: &mut Instant, seq: &mut u64) -> Option<Encoded> {
        let mut state = self.lock();
        loop {
            if self.disconnected.cause().is_some() {
                return None;
            }
            if let Some(frame) = state.outbox.pop_front() {
                drop(state);
                self.bell.notify_all();
                return Some(frame);
            }
            if state.session == Session::New {
                state = self.bell.wait_ignore_poison(state);
                continue;
            }
            let now = Instant::now();
            if now >= *due {
                *due = now + self.liveness.interval;
                *seq += 1;
                return Some(small(Frame::Ping(*seq)));
            }
            (state, _) = (self.bell).wait_timeout_ignore_poison(state, *due - now);
        }
    }

    // ── Waiting ───────────────────────────────────────────────────────

    /// For how long the engine has been silent; nothing while it is heard.
    pub(super) fn silence(&self) -> Option<Duration> {
        let quiet = self.quiet.load(Ordering::Acquire);
        (quiet >= SILENT).then(|| self.liveness.interval.saturating_mul(quiet))
    }

    /// Wait for what `look` finds, for no longer than the liveness's patience, or until `within`
    /// stops it over a silent engine.
    pub(super) fn wait<T>(
        &self,
        within: Option<&Scope>,
        mut look: impl FnMut(&State) -> Option<T>,
    ) -> Result<T, WaitError> {
        Wait::new(self, within, true).until(|state, _| look(state))
    }

    /// Send `frame`, a run or a probe `id`, once the engine is heard and owes nothing; a stop ends
    /// the wait for that at once. Until its last event is taken, the engine is busy with it. A
    /// probe that nobody can stop has the liveness's patience. `run`: a run's time limit.
    pub(super) fn ask<'a>(
        &'a self,
        id: DispatchId,
        run: Option<Duration>,
        frame: Encoded,
        within: Option<&'a Scope>,
        mut listener: Option<SurfaceSink>,
    ) -> Result<Request<'a>, WaitError> {
        let mut wait = Wait::new(self, within, within.is_none() && run.is_none());
        let mut strikes = PendingStops {
            run: run.map(|_| id),
            struck: None,
        };
        let (mut frame, began) = (Some(frame), Instant::now());
        let root = SessionScope::default();
        let above = within.unwrap_or(&root);
        let scope = wait.until(|state, stop| {
            if self.disconnected.cause().is_some() {
                return None;
            }
            let silence = self.silence();
            if state.asked.is_some() || silence.is_some() {
                let unanswered = silence.unwrap_or_else(|| began.elapsed());
                return stop.map(|_| Err(WaitError::GivenUp(unanswered)));
            }
            strikes.tell(self, state, stop);
            let scope = above.child_for(run.unwrap_or(Duration::MAX));
            state.asked = Some(OpenRequest {
                id,
                events: Some(Events::default()),
                scope: scope.clone(),
                listener: listener.take(),
            });
            self.post(state, frame.take()?);
            Some(Ok(scope))
        })??;
        Ok(Request {
            wait,
            id,
            strikes,
            scope,
        })
    }
}

/// One wait for the engine, or a request's waits together.
struct Wait<'a> {
    line: &'a Line,
    within: Option<&'a Scope>,
    /// Bounded from its start, and not only from a stop on.
    is_bounded: bool,
    /// How much of the liveness's patience is spent, as of `looked`.
    spent: Duration,
    looked: Instant,
}

impl<'a> Wait<'a> {
    fn new(line: &'a Line, within: Option<&'a Scope>, is_bounded: bool) -> Self {
        Self {
            line,
            within,
            is_bounded,
            spent: Duration::ZERO,
            looked: Instant::now(),
        }
    }

    /// Wait until `look`, which hears of a stop, finds something. The wait ends without it
    /// - with the connection;
    /// - over a silent engine, at a stop, or after the patience where nobody can stop it;
    /// - over one that is heard, once the patience is spent, whatever else it tells.
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the guard is the loop's own state, retaken by every wait"
    )]
    fn until<T>(
        &mut self,
        mut look: impl FnMut(&mut State, Option<CancelCause>) -> Option<T>,
    ) -> Result<T, WaitError> {
        let line = self.line;
        let patience = line.liveness.patience;
        let mut state = line.lock();
        loop {
            // Read once, so that no wait is ended by a stop that `look` has not heard of.
            let stop = self.within.and_then(Scope::cause);
            if self.is_bounded || stop.is_some() {
                // A time suspended counts for one slice.
                self.spent += self.looked.elapsed().min(POLL_SLICE);
            }
            self.looked = Instant::now();
            if self.spent < patience
                && let Some(found) = look(&mut state, stop)
            {
                return Ok(found);
            }
            let silence = line.silence();
            if let Some(cause) = line.disconnected.cause() {
                return Err(WaitError::Disconnected(cause));
            }
            if let Some(silence) = silence
                && (stop.is_some() || self.within.is_none() && silence >= patience)
            {
                return Err(WaitError::GivenUp(silence));
            }
            if self.spent >= patience {
                return Err(WaitError::GivenUp(self.spent));
            }
            (state, _) = (line.bell).wait_timeout_ignore_poison(state, POLL_SLICE);
        }
    }
}

/// The stops of a run, as the engine is told of them. One can go ahead of its dispatch: the engine
/// then opens the run born cancelled. A probe takes none.
struct PendingStops {
    run: Option<DispatchId>,
    struck: Option<CancelCause>,
}

impl PendingStops {
    /// Tell of `stop` if it is stronger than the last.
    fn tell(&mut self, line: &Line, state: &mut State, stop: Option<CancelCause>) {
        if let (Some(dispatch), Some(cause)) = (self.run, stop)
            && stop > self.struck
        {
            line.post(state, small(Frame::Strike { dispatch, cause }));
            self.struck = stop;
        }
    }
}

/// A run or a probe that the engine has. Dropped before its last event is taken, it is given up.
pub(super) struct Request<'a> {
    wait: Wait<'a>,
    id: DispatchId,
    strikes: PendingStops,
    pub(super) scope: ScopeNode,
}

impl Request<'_> {
    pub(super) fn next(&mut self) -> Result<Event, WaitError> {
        let (line, strikes) = (self.wait.line, &mut self.strikes);
        let event = self.wait.until(|state, stop| {
            strikes.tell(line, state, stop);
            state.next_event()
        })?;
        // The reader may be waiting for its room.
        line.bell.notify_all();
        Ok(event)
    }

    /// Answer one of its enquiries, once what was sent before has been taken: an engine that
    /// asks and does not read fills nobody's memory.
    pub(super) fn answer(&mut self, frame: Encoded) -> Result<(), WaitError> {
        let (line, strikes) = (self.wait.line, &mut self.strikes);
        let mut frame = Some(frame);
        self.wait.until(|state, stop| {
            strikes.tell(line, state, stop);
            state.outbox.is_empty().then_some(())?;
            line.post_answer(state, frame.take()?);
            Some(())
        })
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        let line = self.wait.line;
        line.lock().give_up(self.id);
        line.bell.notify_all();
    }
}
