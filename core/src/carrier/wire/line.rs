//! The front end's half of a connection. A reader and a writer thread serve the socket, so that
//! nobody else ever waits on it: every other wait is on the one lock and bell here, and can end.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::carrier::{Disconnect, Unanswered};
use crate::fact::{ConnectionClosed, ConnectionFailure, ConnectionOperation};
use crate::process::{CancelCause, FirstFailure, POLL_SLICE, Scope};
use crate::protocol::channel::{Liveness, WireChannel};
use crate::protocol::frame::{Encoded, encode};
use crate::protocol::{Control, DispatchId, Event, Frame};
use crate::sync::{CondvarExt as _, LockExt as _};

/// How many bytes of events wait for whoever asked: these, or one event of any size.
pub(super) const ROOM: usize = 64 * 1024 * 1024;

/// The intervals without a byte after which an engine is silent: a ping went out in the first,
/// and its answer had all of the next.
const SILENT: u32 = 2;

/// A frame that cannot be too large.
pub(in crate::carrier) fn small(frame: Frame) -> Encoded {
    let kind = frame.kind();
    encode(frame).unwrap_or_else(|e| unreachable!("a {} frame: {}", kind.describe(), e.describe()))
}

type SilenceWatch = Box<dyn Fn(bool) + Send + Sync>;

/// The transport owns it. Its threads end with the connection, and other holders are weak.
pub(in crate::carrier) struct Line {
    state: Mutex<State>,
    bell: Condvar,
    /// Shut without the lock.
    socket: WireChannel,
    disconnected: Arc<FirstFailure<Disconnect>>,
    pub(super) liveness: Liveness,
    /// How many intervals the reader has waited since the last byte.
    quiet: AtomicU32,
    pub(super) watch: OnceLock<SilenceWatch>,
}

pub(super) struct State {
    pub(super) session: Session,
    /// Frames for the writer.
    outbox: VecDeque<Encoded>,
    /// The request whose last event has not come.
    asked: Option<Asked>,
    /// Its events, each with its size in bytes, and the sum. None without a request.
    events: VecDeque<(Event, usize)>,
    held: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Session {
    /// Nothing was said, so nothing is owed.
    New,
    Opening,
    Attached,
    Ended,
}

struct Asked {
    id: DispatchId,
    is_run: bool,
    /// Nobody waits for it, so its events are dropped. The engine is busy with it none the less.
    given_up: bool,
}

impl Asked {
    /// Whether nothing more comes of it after `event`.
    fn ends_with(&self, event: &Event) -> bool {
        match event {
            Event::Report(_) => self.is_run,
            Event::Reading(_) => !self.is_run,
            Event::Surface(_) | Event::Enquiry { .. } => false,
        }
    }
}

impl State {
    fn awaits(&self, id: DispatchId) -> bool {
        (self.asked.as_ref()).is_some_and(|asked| asked.id == id && !asked.given_up)
    }

    fn next_event(&mut self) -> Option<Event> {
        let (event, size) = self.events.pop_front()?;
        self.held -= size;
        if self
            .asked
            .take_if(|asked| asked.ends_with(&event))
            .is_some()
        {
            self.drop_events();
        }
        Some(event)
    }

    /// Drop what has come of request `id`, and what will.
    fn give_up(&mut self, id: DispatchId) {
        if let Some(mut asked) = self.asked.take_if(|asked| asked.id == id) {
            if !(self.events.iter()).any(|(event, _)| asked.ends_with(event)) {
                asked.given_up = true;
                self.asked = Some(asked);
            }
            self.drop_events();
        }
    }

    fn drop_events(&mut self) {
        self.events.clear();
        self.held = 0;
    }
}

impl Line {
    pub(super) fn new(
        socket: WireChannel,
        disconnected: Arc<FirstFailure<Disconnect>>,
        liveness: Liveness,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                session: Session::New,
                outbox: VecDeque::new(),
                asked: None,
                events: VecDeque::new(),
                held: 0,
            }),
            bell: Condvar::new(),
            socket,
            disconnected,
            liveness,
            quiet: AtomicU32::new(0),
            watch: OnceLock::new(),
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

    /// Latch `cause`, first cause winning, and shut the socket: the engine reads EOF and every
    /// wait here ends.
    pub(super) fn disconnect(&self, cause: Disconnect) -> Disconnect {
        let standing = self.disconnected.latch(cause);
        self.socket.shutdown();
        // Whoever looked before the latch is on the bell once the lock is free.
        drop(self.lock());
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
            && let Some(watch) = self.watch.get()
        {
            watch(quiet >= SILENT);
        }
    }

    /// Queue an event for whoever waits for it, once there is room; drop one that nobody does.
    pub(super) fn deliver(&self, id: DispatchId, event: Event, size: usize) {
        let mut state = self.lock();
        while state.awaits(id)
            && !state.events.is_empty()
            && state.held + size > ROOM
            && self.disconnected.cause().is_none()
        {
            state = self.bell.wait_ignore_poison(state);
        }
        if state.awaits(id) {
            state.held += size;
            state.events.push_back((event, size));
        } else {
            let over = |asked: &mut Asked| asked.id == id && asked.ends_with(&event);
            let _ = state.asked.take_if(over);
        }
        drop(state);
        self.bell.notify_all();
    }

    /// How many bytes of events wait.
    #[cfg(all(test, unix))]
    pub(super) fn held(&self) -> usize {
        self.lock().held
    }

    // ── The writer's side ─────────────────────────────────────────────

    /// Write what is sent, and a ping every interval, until the connection ends.
    pub(super) fn write_to(&self, mut channel: WireChannel) {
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
    ) -> Result<T, Unanswered> {
        Wait::new(self, within, true).until(|state, _| look(state))
    }

    /// Send `frame`, a run or a probe `id`, once the engine is heard and owes nothing; a stop ends
    /// the wait for that at once. Until its last event is taken, the engine is busy with it. A
    /// probe that nobody can stop has the liveness's patience.
    pub(super) fn ask<'a>(
        &'a self,
        id: DispatchId,
        is_run: bool,
        frame: Encoded,
        within: Option<&'a Scope>,
    ) -> Result<Request<'a>, Unanswered> {
        let mut wait = Wait::new(self, within, within.is_none() && !is_run);
        let mut strikes = Strikes {
            run: is_run.then_some(id),
            struck: None,
        };
        let (mut frame, began) = (Some(frame), Instant::now());
        wait.until(|state, stop| {
            if self.disconnected.cause().is_some() {
                return None;
            }
            let silence = self.silence();
            if state.asked.is_some() || silence.is_some() {
                let unanswered = silence.unwrap_or_else(|| began.elapsed());
                return stop.map(|_| Err(Unanswered::GivenUp(unanswered)));
            }
            strikes.tell(self, state, stop);
            state.asked = Some(Asked {
                id,
                is_run,
                given_up: false,
            });
            self.post(state, frame.take()?);
            Some(Ok(()))
        })??;
        Ok(Request { wait, id, strikes })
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
    ) -> Result<T, Unanswered> {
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
                return Err(Unanswered::Disconnected(cause));
            }
            if let Some(silence) = silence
                && (stop.is_some() || self.within.is_none() && silence >= patience)
            {
                return Err(Unanswered::GivenUp(silence));
            }
            if self.spent >= patience {
                return Err(Unanswered::GivenUp(self.spent));
            }
            (state, _) = (line.bell).wait_timeout_ignore_poison(state, POLL_SLICE);
        }
    }
}

/// The stops of a run, as the engine is told of them. One can go ahead of its dispatch: the engine
/// then opens the run born cancelled. A probe takes none.
struct Strikes {
    run: Option<DispatchId>,
    struck: Option<CancelCause>,
}

impl Strikes {
    /// Tell of `stop` if it is stronger than the last.
    fn tell(&mut self, line: &Line, state: &mut State, stop: Option<CancelCause>) {
        if let (Some(dispatch), Some(cause)) = (self.run, stop)
            && stop > self.struck
        {
            let strike = Control::Strike { dispatch, cause };
            line.post(state, small(Frame::Control(strike)));
            self.struck = stop;
        }
    }
}

/// A run or a probe that the engine has. Dropped before its last event is taken, it is given up.
pub(super) struct Request<'a> {
    wait: Wait<'a>,
    id: DispatchId,
    strikes: Strikes,
}

impl Request<'_> {
    pub(super) fn next(&mut self) -> Result<Event, Unanswered> {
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
    pub(super) fn answer(&mut self, frame: Encoded) -> Result<(), Unanswered> {
        let (line, strikes) = (self.wait.line, &mut self.strikes);
        let mut frame = Some(frame);
        self.wait.until(|state, stop| {
            strikes.tell(line, state, stop);
            state.outbox.is_empty().then_some(())?;
            line.post(state, frame.take()?);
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
