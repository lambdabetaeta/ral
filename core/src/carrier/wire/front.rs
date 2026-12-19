//! The front-end's wire carrier: the engine runs across a duplex stream, frames
//! crossing on a [`WireChannel`] as length-prefixed JSON.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, mpsc};
use std::time::Duration;

use crate::carrier::{
    ClientEndpoint, Disconnect, Host, Line, ProbeError, READER_RECORDS_DISCONNECT, Transport,
    mint_dispatch_id,
};
use crate::carrier::{ControlRoute, ControlSender, DispatchLoss, EventReceiver, forbid_reentry};
use crate::data::FOValue;
use crate::error::Error;
use crate::fact::{
    ConnectionClosed, ConnectionFault, ConnectionOperation, Probe, ProbeFailure, ProtocolFailure,
    ProtocolOperation, ProtocolPeer, ProtocolPhase, Reason,
};
use crate::process::{FirstFailure, Scope};
use crate::protocol::channel::{Liveness, WireChannel, WireStream, WriteError, ticks};
use crate::protocol::{
    Attach, DispatchId, EnquiryId, Event, Frame, Report, Run, SessionEvent, WireError,
};
use crate::shell::runtime::DeferredSink;
use crate::sync::{CondvarExt as _, LockExt};

/// The out-of-process transport: the engine runs across a duplex stream, frames
/// crossing on a `WireChannel` as length-prefixed JSON.
///
/// [`WireTransport::adopt`] drives an *existing* stream, in production the
/// virtual socket into a guest VM, whose failure mode is silence rather than
/// EOF, and so runs a ticker.
///
/// The reader forwards events and counts any frame as a heartbeat response.
pub struct WireTransport {
    endpoint: ClientEndpoint,
    /// Owned here alone; see [`Line`].
    line: Arc<Line>,
    /// Never joined: the thread exits when the channel closes. `Mutex` only
    /// for `Sync`.
    _reader: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// `Ping`s sent with no frame back since — what the ticker counts silence
    /// in. Any frame read resets it; see [`Liveness::probes`].
    unanswered: Arc<AtomicU32>,
    /// The heartbeat still owed, parked by [`WireTransport::adopt`] and taken
    /// by the first [`WireTransport::attach`].
    pending_heartbeat: Mutex<Option<Liveness>>,
    session: Arc<(Mutex<SessionState>, Condvar)>,
    /// How long [`WireTransport::await_attached`] waits for the verdict before
    /// declaring the engine [`Disconnect::Silent`].
    patience: Duration,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionState {
    Opening,
    Attached,
    Ended,
}

/// On every exit, record a disconnect cause before dropping `event_tx`.
fn spawn_wire_reader(
    mut reader_ch: WireChannel,
    event_tx: mpsc::Sender<(DispatchId, Event)>,
    deferred_sink: Arc<Mutex<Option<Arc<dyn DeferredSink>>>>,
    disconnected: Arc<FirstFailure<Disconnect>>,
    unanswered: Arc<AtomicU32>,
    session: Arc<(Mutex<SessionState>, Condvar)>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        struct RecordDisconnectOnExit<'a> {
            disconnected: &'a FirstFailure<Disconnect>,
            session: &'a (Mutex<SessionState>, Condvar),
        }
        impl Drop for RecordDisconnectOnExit<'_> {
            fn drop(&mut self) {
                self.disconnected
                    .latch(Disconnect::Closed(ConnectionClosed::ReaderThreadEnded));
                self.session.1.notify_all();
            }
        }
        let _record_disconnect = RecordDisconnectOnExit {
            disconnected: &disconnected,
            session: &session,
        };

        loop {
            if disconnected.cause().is_some() {
                break;
            }
            match reader_ch.read_frame() {
                Ok(Some(frame)) => {
                    unanswered.store(0, Ordering::Relaxed);
                    // A `Pong`'s whole job is the reset above.
                    match frame {
                        Frame::Event { id, event } => {
                            if event_tx.send((id, event)).is_err() {
                                break;
                            }
                        }
                        Frame::Session(SessionEvent::DeferredSurface(batch)) => {
                            let sink = deferred_sink.lock_ignore_poison().clone();
                            if let Some(sink) = sink {
                                sink.deliver(batch);
                            }
                        }
                        Frame::Session(SessionEvent::Attached) => {
                            *session.0.lock_ignore_poison() = SessionState::Attached;
                            session.1.notify_all();
                        }
                        Frame::Session(SessionEvent::Ended) => {
                            *session.0.lock_ignore_poison() = SessionState::Ended;
                            session.1.notify_all();
                            break;
                        }
                        Frame::Session(SessionEvent::Refused(msg)) => {
                            disconnected.latch(Disconnect::Refused(msg));
                            break;
                        }
                        Frame::Pong(_) => {}
                        other => {
                            let state = *session.0.lock_ignore_poison();
                            let phase = match state {
                                SessionState::Opening => ProtocolPhase::AwaitAttach,
                                SessionState::Attached | SessionState::Ended => {
                                    ProtocolPhase::Attached
                                }
                            };
                            disconnected.latch(Disconnect::Faulted(
                                ConnectionFault::UnexpectedFrame {
                                    receiver: ProtocolPeer::Frontend,
                                    phase,
                                    actual: other.kind(),
                                },
                            ));
                            break;
                        }
                    }
                }
                Ok(None) => {
                    disconnected.latch(Disconnect::Closed(ConnectionClosed::Eof(
                        ProtocolPeer::Engine,
                    )));
                    break;
                }
                Err(error) => {
                    disconnected.latch(Disconnect::Closed(ConnectionClosed::Frame(error.cause)));
                    match error.dump {
                        Some(crate::protocol::FrameDump::Written(path)) => {
                            crate::errln!(
                                "engine: raw frame written to {}",
                                crate::path::shown(&path)
                            );
                        }
                        Some(crate::protocol::FrameDump::Failed(error)) => {
                            crate::errln!("engine: raw frame not kept: {error}");
                        }
                        None => {}
                    }
                    break;
                }
            }
        }
    })
}

/// Heartbeats start after `Attach` is written. A silence disconnect shuts down
/// the socket without waiting for the write lock, waking the reader.
fn spawn_heartbeat(line: Weak<Line>, unanswered: Arc<AtomicU32>, liveness: Liveness) {
    let patience = liveness.probes();
    std::thread::spawn(move || {
        let mut seq: u64 = 0;
        loop {
            std::thread::sleep(liveness.interval);
            // Held for one tick, never across the sleep.
            let Some(line) = line.upgrade() else { break };
            if line.disconnected.cause().is_some() {
                break;
            }
            // Only probes this thread actually sent can condemn the peer, so a
            // host that was asleep — sending none — wakes accusing nobody.
            if unanswered.load(Ordering::Relaxed) >= patience {
                line.disconnect(Disconnect::Silent(liveness.deadline));
                break;
            }
            seq += 1;
            match line.write(Frame::Ping(seq)) {
                Err(WriteError::Disconnected) => break,
                Err(WriteError::Unencodable(e)) => {
                    unreachable!("a ping is a few bytes: {}", e.describe())
                }
                Ok(()) => {}
            }
            unanswered.fetch_add(1, Ordering::Relaxed);
        }
    });
}

impl WireTransport {
    /// Drive the protocol over an existing duplex `stream`.
    ///
    /// `stream` is the virtual-socket connection to the engine in the guest —
    /// an `AF_VSOCK` descriptor under Virtualization.framework, an `AF_UNIX`
    /// socket under `OpenVMM` — adopted through [`WireStream`],
    /// whose docs say why std's stream types can carry either. Such a stream
    /// can fall silent without ever tearing, so the first
    /// [`WireTransport::attach`] spawns a heartbeat ticker under `liveness`.
    ///
    /// # Errors
    /// Returns `Err` if the stream cannot be duplicated into separate read
    /// and write handles.
    pub fn adopt(stream: impl Into<WireStream>, liveness: Liveness) -> io::Result<Self> {
        let reader_ch = WireChannel::from_stream(stream);
        // A duplicate fd, so the reader can park in `read_frame` while the
        // ticker and the front-end write on the same socket.
        let writer = reader_ch.try_clone()?;
        let deadline = writer.set_write_deadline(liveness.deadline);
        // Shutdown must not wait for a blocked writer.
        let shutdown = writer.try_clone()?;

        let disconnected = Arc::new(FirstFailure::default());
        let unanswered = Arc::new(AtomicU32::new(0));
        let (event_tx, event_rx) = mpsc::channel();
        let session = Arc::new((Mutex::new(SessionState::Opening), Condvar::new()));
        let line = Arc::new(Line {
            channel: Mutex::new(writer),
            shutdown,
            disconnected: disconnected.clone(),
        });
        let control = ControlSender::new(ControlRoute::Wire(Arc::downgrade(&line)));
        let endpoint = ClientEndpoint::new(control, EventReceiver::new(event_rx), disconnected);
        // Darwin refuses options on a socket whose peer is already gone:
        // the death Linux learns at the first read, learnt here.
        if let Err(e) = deadline {
            line.disconnect(Disconnect::Closed(ConnectionClosed::Io {
                operation: ConnectionOperation::SetWriteDeadline,
                cause: crate::io::failure(&e),
            }));
        }
        let reader = spawn_wire_reader(
            reader_ch,
            event_tx,
            endpoint.deferred_sink.clone(),
            endpoint.disconnected.clone(),
            unanswered.clone(),
            session.clone(),
        );

        Ok(Self {
            endpoint,
            line,
            _reader: Mutex::new(Some(reader)),
            unanswered,
            pending_heartbeat: Mutex::new(Some(liveness)),
            session,
            patience: liveness.deadline,
        })
    }

    /// Write `attach`, the only legal first frame, and only then start the
    /// heartbeat: no `Ping` may precede the handshake. The verdict is
    /// [`Self::await_attached`]'s.
    pub fn attach(&self, attach: Attach) {
        // No session yet to refuse into: the refusal is the attach's verdict.
        if let Err(WriteError::Unencodable(e)) = self.write(Frame::Attach(attach)) {
            self.disconnect(Disconnect::Refused(WireError::of(&Error::new(
                Reason::Protocol(Box::new(ProtocolFailure::Unencodable {
                    operation: ProtocolOperation::Attach,
                    cause: e,
                })),
            ))));
            return;
        }
        let pending = self.pending_heartbeat.lock_ignore_poison().take();
        if let Some(liveness) = pending {
            // Silence is counted from here, not from `adopt`: a front-end that
            // adopted long before attaching must not find its booting engine
            // already declared `Silent` on the heartbeat's first tick.
            self.unanswered.store(0, Ordering::Relaxed);
            spawn_heartbeat(
                Arc::downgrade(&self.line),
                self.unanswered.clone(),
                liveness,
            );
        }
    }

    /// Block until the engine answers the `Attach` this transport wrote, so a
    /// refusal is learnt at construction, not at the first dispatch.
    ///
    /// Patience is spent in waits this thread observed, never in elapsed
    /// clock: a suspended host resumes mid-wait having watched one tick, not
    /// the thousands its clock ran through. Same law as [`Liveness::probes`].
    ///
    /// # Errors
    /// A refused `Attach`, a closed connection, or
    /// [`Disconnect::Silent`] once no verdict arrives within `self.patience`.
    pub fn await_attached(&self) -> Result<(), Disconnect> {
        self.await_state(SessionState::Attached)
    }

    /// End the remote session and await proof that its workers have torn down.
    ///
    /// # Errors
    /// A disconnected transport or missing teardown acknowledgment.
    pub fn end(&self) -> Result<(), Disconnect> {
        forbid_reentry(self);
        if *self.session.0.lock_ignore_poison() == SessionState::Ended {
            return Ok(());
        }
        if let Some(cause) = self.disconnect_cause() {
            return Err(cause);
        }
        if let Err(WriteError::Unencodable(e)) = self.write(Frame::Detach) {
            return Err(
                self.disconnect(Disconnect::Faulted(ConnectionFault::Unencodable {
                    operation: ProtocolOperation::Detach,
                    cause: e,
                })),
            );
        }
        self.await_state(SessionState::Ended)
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "the guard is the loop's own state, retaken by every wait"
    )]
    fn await_state(&self, wanted: SessionState) -> Result<(), Disconnect> {
        const TICK: Duration = Duration::from_millis(100);
        let mut left = ticks(self.patience, TICK);
        let mut guard = self.session.0.lock_ignore_poison();
        loop {
            // Acknowledged teardown survives EOF; attachment does not.
            if wanted == SessionState::Ended && *guard == wanted {
                return Ok(());
            }
            if let Some(cause) = self.disconnect_cause() {
                return Err(cause);
            }
            if *guard == wanted {
                return Ok(());
            }
            if left == 0 {
                return Err(self.line.disconnect(Disconnect::Silent(self.patience)));
            }
            let (next, timed_out) = self.session.1.wait_timeout_ignore_poison(guard, TICK);
            guard = next;
            if timed_out.timed_out() {
                left -= 1;
            }
        }
    }

    fn write(&self, frame: Frame) -> Result<(), WriteError> {
        self.line.write(frame)
    }
}

impl Drop for WireTransport {
    /// The session's end: the engine reads EOF.
    fn drop(&mut self) {
        self.line
            .disconnect(Disconnect::Closed(ConnectionClosed::TransportDropped));
    }
}

impl Transport for WireTransport {
    fn endpoint(&self) -> &ClientEndpoint {
        &self.endpoint
    }

    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        _host: &Arc<dyn Host>,
        _within: Option<&Scope>,
    ) -> Result<(), DispatchLoss> {
        // The reader may have recorded a disconnect while the socket is still writable.
        if let Some(cause) = self.disconnect_cause() {
            return Err(DispatchLoss::NotSent(cause));
        }
        match self.write(Frame::Dispatch {
            id,
            run: Box::new(run),
        }) {
            Ok(()) => Ok(()),
            Err(WriteError::Unencodable(e)) => {
                let report =
                    Report::refused(Reason::Protocol(Box::new(ProtocolFailure::Unencodable {
                        operation: ProtocolOperation::Dispatch,
                        cause: e,
                    })));
                self.endpoint
                    .events
                    .stash
                    .lock_ignore_poison()
                    .push_back((id, Event::Report(report)));
                Ok(())
            }
            Err(WriteError::Disconnected) => Err(DispatchLoss::InFlight(
                self.disconnect_cause()
                    .expect("a failed write records the disconnect before returning"),
            )),
        }
    }

    fn probe(&self, probe: &Probe) -> Result<FOValue, ProbeError> {
        forbid_reentry(self);
        if let Some(cause) = self.disconnect_cause() {
            return Err(ProbeError::Disconnected(cause));
        }
        let id = mint_dispatch_id();
        let rejected = |cause| ProbeError::Rejected {
            probe: probe.clone(),
            cause,
        };
        if let Err(WriteError::Unencodable(e)) = self.write(Frame::Probe {
            id,
            probe: probe.clone(),
        }) {
            return Err(rejected(ProbeFailure::Unencodable(e)));
        }
        // `recv` drains the stash first, so restore unrelated events after the loop.
        let mut carried = VecDeque::new();
        let outcome = loop {
            match self.endpoint.events.recv() {
                Some((did, Event::Reading(answer))) if did == id => {
                    break answer.map_err(rejected);
                }
                Some(item) => carried.push_back(item),
                None => {
                    break Err(ProbeError::Disconnected(
                        self.disconnect_cause().expect(READER_RECORDS_DISCONNECT),
                    ));
                }
            }
        };
        self.endpoint
            .events
            .stash
            .lock_ignore_poison()
            .extend(carried);
        outcome
    }

    /// Also shuts the connection, so the engine sees EOF.
    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.line.disconnect(cause)
    }

    /// An answer the fuse refuses is replaced by its refusal, so the parked
    /// engine is not left waiting.
    fn answer(&self, eid: EnquiryId, answer: Result<FOValue, Error>) {
        let answer = answer.map_err(|e| WireError::of(&e));
        if let Err(WriteError::Unencodable(e)) = self.write(Frame::Answer { id: eid, answer }) {
            let refusal = Error::new(Reason::Protocol(Box::new(ProtocolFailure::Unencodable {
                operation: ProtocolOperation::Answer,
                cause: e,
            })));
            let _ = self.write(Frame::Answer {
                id: eid,
                answer: Err(WireError::of(&refusal)),
            });
        }
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
