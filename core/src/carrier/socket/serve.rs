//! Run an engine session over a framed socket.
//!
//! From its first byte on, a front end that falls silent is dead. On exit the
//! reader cancels the in-flight dispatch and session scope, then waits for the worker.

use std::collections::HashMap;
use std::os::unix::io::FromRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::authority::policy::GrantStack;
use crate::data::FOValue;
use crate::engine::{Engine, EngineDefinition};
use crate::error::Error;
use crate::fact::Probe;
use crate::fact::{
    ConnectionFault, FrameFailure, IoOperation, IoSubject, OWN_FAILURE, ProbeFailure,
    ProtocolFailure, ProtocolOperation, ProtocolPeer, ProtocolPhase,
};
use crate::process::{POLL_SLICE, RootCause, Scope, SessionScope, wait_ended};
use crate::protocol::channel::{self, WriteError};
use crate::protocol::frame::encode;
use crate::protocol::{
    Attach, DispatchId, EnquiryId, Event, Fault, Frame, FreshSession, Origin, PROTOCOL_VERSION,
    Report, Run, SessionEvent,
};
use crate::shell::run::{ReportFault, RunRequest};
use crate::shell::runtime::{EventSink, SessionHost, Surfaced};
use crate::site::{Silent, site};
use crate::sync::LockExt;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// Send a dispatch's events. An unencodable event returns `Unencodable`.
type DispatchEventSender = Arc<dyn Fn(DispatchId, Event) -> Result<(), WriteError> + Send + Sync>;

/// Attach the dispatch ID to every surfaced value.
struct Surface {
    id: DispatchId,
    send_event: DispatchEventSender,
}

impl EventSink for Surface {
    fn emit(&self, ev: Surfaced, _: &Scope) {
        if let Err(WriteError::Unencodable(e)) = (self.send_event)(self.id, Event::Surface(ev)) {
            crate::errln!("engine: dropped a surface value: {}", e.to_string());
        }
    }
}

/// A failed write sets `channel_fault`, so that the reader can tell it from a clean EOF, and then
/// shuts the socket under the write lock. A poisoned lock may hide a partial write and must
/// stay poisoned.
fn write_or_disconnect(
    writer: &Mutex<channel::Channel>,
    channel_fault: &AtomicBool,
    frame: Frame,
) -> Result<(), WriteError> {
    let encoded = encode(frame).map_err(WriteError::Unencodable)?;
    let mut channel = writer
        .lock_strict()
        .expect("a poisoned channel stays poisoned");
    channel.put(&encoded).map_err(|_| {
        channel_fault.store(true, Ordering::SeqCst);
        channel.shutdown();
        WriteError::Disconnected
    })
}

/// Oversized reports and readings are replaced with a fault for the same dispatch.
fn engine_write(
    writer: &Mutex<channel::Channel>,
    channel_fault: &AtomicBool,
    frame: Frame,
) -> Result<(), WriteError> {
    let replaceable = match &frame {
        Frame::Event {
            id,
            event: Event::Report(_),
        } => Some((*id, false)),
        Frame::Event {
            id,
            event: Event::Reading(_),
        } => Some((*id, true)),
        _ => None,
    };
    match (
        write_or_disconnect(writer, channel_fault, frame),
        replaceable,
    ) {
        (Err(WriteError::Unencodable(e)), Some((id, reading))) => {
            let event = fault(reading, ReportFault::Unencodable(e));
            write_or_disconnect(writer, channel_fault, Frame::Event { id, event })
        }
        (outcome, _) => outcome,
    }
}

/// Log and drop an unencodable frame when no reply can carry the error.
fn engine_send(writer: &Mutex<channel::Channel>, channel_fault: &AtomicBool, frame: Frame) {
    let kind = frame.kind();
    if let Err(WriteError::Unencodable(e)) = engine_write(writer, channel_fault, frame) {
        crate::errln!(
            "engine: dropped a {} frame: {}",
            kind.to_string(),
            e.to_string()
        );
    }
}

/// In how many waits the reader counts out a silence. A count excludes the time that the
/// machine is suspended.
const TICKS: u32 = 30;

/// Bound teardown if a run ignores cancellation. Process exit skips worker
/// destructors and can leave staged `.ral-write-` files behind.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

/// The way out to the front end, and the questions that await its answers.
struct ChannelHost {
    writer: Arc<Mutex<channel::Channel>>,
    fault: Arc<AtomicBool>,
    /// Enquiry ids are session-wide so late answers cannot reach a later asker.
    next: AtomicU64,
    senders: Mutex<HashMap<EnquiryId, mpsc::SyncSender<Result<FOValue, Fault>>>>,
}

impl ChannelHost {
    fn answer(&self, eid: EnquiryId, answer: Result<FOValue, Fault>) {
        let sender = self.senders.lock_ignore_poison().remove(&eid);
        if let Some(tx) = sender {
            let _ = tx.send(answer);
        }
    }

    /// Send the question that `frame` makes, and wait for its answer or for `scope` to end.
    fn ask(&self, frame: impl FnOnce(EnquiryId) -> Frame, scope: &Scope) -> Result<FOValue, Error> {
        let eid = EnquiryId(self.next.fetch_add(1, Ordering::Relaxed));
        // Register before sending the enquiry so an immediate answer has a receiver.
        let (tx, rx) = mpsc::sync_channel(1);
        self.senders.lock_ignore_poison().insert(eid, tx);

        if let Err(e) = engine_write(&self.writer, &self.fault, frame(eid)) {
            self.senders.lock_ignore_poison().remove(&eid);
            return Err(Error::new(match e {
                WriteError::Disconnected => ProtocolFailure::ConnectionLostDuringEnquiry,
                WriteError::Unencodable(cause) => ProtocolFailure::Unencodable {
                    operation: ProtocolOperation::Enquiry,
                    cause,
                },
            }));
        }

        // The sender is removed only to answer or when this call returns.
        const ORPHANED: &str = "an enquiry lost its sender before receiving an answer";

        // A ready answer takes precedence over cancellation; check both before waiting.
        loop {
            match rx.try_recv() {
                Ok(answer) => return answer.map_err(Fault::into_error),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => unreachable!("{ORPHANED}"),
            }
            if scope.poll().is_err() {
                self.senders.lock_ignore_poison().remove(&eid);
                let withdrawn = Frame::Session(SessionEvent::Withdrawn(eid));
                engine_send(&self.writer, &self.fault, withdrawn);
                // Any error: the asker is stopped, which outranks it.
                return Err(Error::new(ProtocolFailure::ConnectionLostDuringEnquiry));
            }
            match rx.recv_timeout(POLL_SLICE) {
                Ok(answer) => return answer.map_err(Fault::into_error),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => unreachable!("{ORPHANED}"),
            }
        }
    }
}

/// The [`SessionHost`] of the workers that one run begins. They may settle and ask after it, so
/// what they say goes as `Frame::Session`.
struct RunHost {
    channel: Arc<ChannelHost>,
    id: DispatchId,
    scope: Scope,
}

impl SessionHost for RunHost {
    fn deliver(&self, _: &Scope, batch: Vec<Surfaced>) -> std::io::Result<()> {
        let settled = Frame::Session(SessionEvent::DeferredSurface(batch));
        engine_send(&self.channel.writer, &self.channel.fault, settled);
        Ok(())
    }

    fn enquire(&self, request: FOValue, scope: &Scope) -> Result<FOValue, Error> {
        let run = scope.lies_under(&self.scope).then_some(self.id);
        let frame = |id| Frame::Session(SessionEvent::Enquiry { id, run, request });
        self.channel.ask(frame, scope)
    }
}

/// Runs and probes are mutually exclusive; either receives a busy refusal
/// while the worker holds a claim.
enum WorkItem {
    /// The run's frame is parented by this scope.
    Run(Box<Run>, Scope),
    Probe(Probe),
}

/// Report that the worker rejected the request before starting it.
fn refusal(probing: bool) -> Event {
    if probing {
        Event::Reading(Err(ProbeFailure::Busy))
    } else {
        Event::Report(Report::refused(ProtocolFailure::Busy.into()))
    }
}

/// Report a failure after admission; the run may have started.
fn fault(probing: bool, fault: ReportFault) -> Event {
    if probing {
        Event::Reading(Err(match fault {
            ReportFault::WorkerPanicked => ProbeFailure::WorkerPanicked,
            ReportFault::Unencodable(cause) => ProbeFailure::Unencodable(cause),
        }))
    } else {
        Event::Report(Report::faulted(fault))
    }
}

/// Admission guard for a run or probe. It releases the busy flag on drop,
/// including during unwinding.
struct Dispatch {
    id: DispatchId,
    busy: Arc<AtomicBool>,
}

impl Dispatch {
    fn claim(busy: &Arc<AtomicBool>, id: DispatchId) -> Option<Self> {
        busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self {
                id,
                busy: busy.clone(),
            })
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::Release);
    }
}

/// Adopt the socket the front-end left on fd 3 and run the engine on it, beneath `house`,
/// this machine's own ceiling. A front end that is silent, or takes nothing, for `patience` is
/// dead.
///
/// # Panics
/// Panics if the inherited socket cannot be cloned for the writer.
pub fn run_engine(
    definitions: &'static [EngineDefinition],
    house: &GrantStack,
    patience: Duration,
) -> ! {
    crate::process::seal();
    // SAFETY: fd 3 is the socket inherited from the front-end
    let stream = unsafe { UnixStream::from_raw_fd(guest_abi::layout::ENGINE_FD) };
    // fd 3 survived exec into the engine. Set CLOEXEC before spawning any commands.
    if let Err(e) = rustix::io::fcntl_setfd(&stream, rustix::io::FdFlags::CLOEXEC) {
        crate::errln!("engine: failed to set CLOEXEC on the socket: {e}");
        site!(
            Silent::EngineAdoptExit,
            std::process::exit(OWN_FAILURE.get().into())
        );
    }
    let reader_ch = channel::Channel::from_stream(stream);
    site!(
        Silent::EngineSessionExit,
        std::process::exit(
            engine_session(reader_ch, definitions, house, patience, patience).into()
        )
    );
}

/// Restore the working directory at single-threaded startup. A child inherits
/// its logical cwd from its marshalled parent.
fn restore_process_cwd(attach: &Attach) {
    if let Origin::Fresh(FreshSession { cwd, .. }) = &attach.origin
        && let cwd = cwd.native()
        && crate::host::cwd().is_some_and(|d| d.as_path() != cwd)
        && let Err(e) = site!(Silent::EngineProcessCwd, std::env::set_current_dir(cwd))
    {
        crate::errln!(
            "engine: failed to set cwd to {}: {e}",
            crate::path::shown(cwd)
        );
    }
}

/// Serve an engine session over an open channel.
///
/// Returns `0` after clean EOF or acknowledged detach, `1` after a refused
/// attach, protocol or I/O fault, or failed teardown.
///
/// # Panics
/// Panics if the channel cannot be cloned for the writer.
fn engine_session(
    reader_ch: channel::Channel,
    definitions: &'static [EngineDefinition],
    house: &GrantStack,
    silence: Duration,
    write_stall: Duration,
) -> u8 {
    let writer_ch = reader_ch.try_clone().expect("try_clone engine channel");
    writer_ch
        .set_write_deadline(write_stall)
        .expect("set write deadline on engine channel");
    let writer = Arc::new(Mutex::new(writer_ch));
    let channel_fault = Arc::new(AtomicBool::new(false));

    // An engine may be made long before it is spoken to; the read below meets any error.
    let _ = reader_ch.poll_readable(None);
    let mut read_frame = {
        // Shut without the write lock, which a stalled write holds.
        let socket = reader_ch.try_clone().expect("try_clone engine channel");
        let channel_fault = Arc::clone(&channel_fault);
        let (mut reader_ch, mut silent_ticks) = (reader_ch, 0);
        move || {
            let read = reader_ch.read_frame_at(silence / TICKS, |came| {
                silent_ticks = if came { 0 } else { silent_ticks + 1 };
                if silent_ticks == TICKS {
                    crate::errln!(
                        "engine: front-end silent for {}s; failing the in-flight run and exiting",
                        silence.as_secs()
                    );
                    channel_fault.store(true, Ordering::SeqCst);
                    socket.shutdown();
                }
            })?;
            Ok::<_, FrameFailure>(read.map(|(frame, _)| frame))
        }
    };

    let refuse = |refused: Error| {
        crate::errln!("engine: {}", refused.plain());
        engine_send(
            &writer,
            &channel_fault,
            Frame::Session(SessionEvent::Refused(refused.into())),
        );
        OWN_FAILURE.get()
    };
    let engine = match read_frame() {
        Ok(Some(Frame::Attach(attach))) => {
            restore_process_cwd(&attach);
            // Colour follows the front end's terminal settings.
            attach.engine.terminal.seat();
            match Engine::boot(definitions, house, attach, SessionScope::default()) {
                Ok(engine) => engine,
                Err(refused) => return refuse(refused),
            }
        }
        Ok(None) => return 0,
        Ok(Some(frame)) => {
            let fault = ConnectionFault::UnexpectedFrame {
                receiver: ProtocolPeer::Engine,
                phase: ProtocolPhase::AwaitAttach,
                actual: frame.kind(),
            };
            crate::errln!("engine: {}", fault.to_string());
            return OWN_FAILURE.get();
        }
        // The front end reads this refusal's version, and not its body.
        Err(FrameFailure::Version(front)) => {
            return refuse(super::mismatch(front, PROTOCOL_VERSION));
        }
        Err(e) => {
            crate::errln!("engine: read error awaiting attach: {}", e.to_string());
            return OWN_FAILURE.get();
        }
    };

    // Keep the scopes on the reader thread for strikes and teardown.
    let (scopes, within) = (engine.scopes().clone(), engine.shell.run_cancel_handle());
    let busy = Arc::new(AtomicBool::new(false));
    let workers = engine.shell.session.workers.clone();
    let (run_tx, run_rx) = mpsc::channel::<(Dispatch, WorkItem)>();
    let host = Arc::new(ChannelHost {
        writer: writer.clone(),
        fault: channel_fault.clone(),
        next: AtomicU64::default(),
        senders: Mutex::default(),
    });
    let send_event: DispatchEventSender = {
        let (writer, fault) = (writer.clone(), channel_fault.clone());
        Arc::new(move |id, event| engine_write(&writer, &fault, Frame::Event { id, event }))
    };

    // ── Worker thread: owns the engine ─────────────────────────────
    let worker = {
        let (send_event, host) = (send_event.clone(), host.clone());
        std::thread::Builder::new().spawn(move || {
            let mut engine = engine;
            while let Ok((claim, item)) = run_rx.recv() {
                let id = claim.id;
                // `Shell::run` handles run panics. Also report panics in a probe
                // or while forming the report.
                let probing = matches!(item, WorkItem::Probe(_));
                let event = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match item {
                    WorkItem::Run(run, scope) => {
                        let enquiry = |request, scope: &Scope| {
                            let frame = |asked| {
                                let event = Event::Enquiry { id: asked, request };
                                Frame::Event { id, event }
                            };
                            host.ask(frame, scope)
                        };
                        let request = RunRequest {
                            run: *run,
                            surface: Some(Arc::new(Surface {
                                id,
                                send_event: send_event.clone(),
                            })),
                            session: Some(Arc::new(RunHost {
                                channel: host.clone(),
                                id,
                                scope: scope.clone(),
                            })),
                            enquiry: Some(&enquiry),
                        };
                        Event::Report(engine.run(request, &scope))
                    }
                    WorkItem::Probe(probe) => Event::Reading(Ok(engine.probe(&probe))),
                }))
                .unwrap_or_else(|_| fault(probing, ReportFault::WorkerPanicked));

                // Release admission before replying so the client can send its
                // next request immediately. The worker still writes in order.
                drop(claim);
                let _ = send_event(id, event);
            }
        })
    };
    let worker = match worker {
        Ok(worker) => worker,
        Err(e) => {
            return refuse(Error::io(
                IoOperation::StartThread,
                IoSubject::Thread("engine worker".into()),
                &e,
            ));
        }
    };

    engine_send(
        &writer,
        &channel_fault,
        Frame::Session(SessionEvent::Attached),
    );

    // Refuse a busy request before opening a scope for it.
    let admit = |id: DispatchId, probing: bool| {
        let claim = Dispatch::claim(&busy, id);
        if claim.is_none() {
            let _ = send_event(id, refusal(probing));
        }
        claim
    };

    // ── Reader loop (this thread) ──────────────────────────────────
    enum SessionEnd {
        Detached,
        Closed,
        Corrupt,
    }

    let end = loop {
        let frame = match read_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) => break SessionEnd::Closed,
            Err(e) => {
                crate::errln!("engine: read error: {}", e.to_string());
                break SessionEnd::Corrupt;
            }
        };
        // A closed work channel means the request cannot be reported.
        match frame {
            Frame::Dispatch { id, run } => {
                if let Some(claim) = admit(id, false)
                    && run_tx
                        .send((claim, WorkItem::Run(run, scopes.open(id, &within))))
                        .is_err()
                {
                    break SessionEnd::Corrupt;
                }
            }
            Frame::Probe { id, probe } => {
                if let Some(claim) = admit(id, true)
                    && run_tx.send((claim, WorkItem::Probe(probe))).is_err()
                {
                    break SessionEnd::Corrupt;
                }
            }
            Frame::Answer { id, answer } => host.answer(id, answer),
            Frame::Strike { dispatch, cause } => scopes.strike(dispatch, cause),
            Frame::Detach => break SessionEnd::Detached,
            Frame::Ping(seq) => engine_send(&writer, &channel_fault, Frame::Pong(seq)),
            out_of_protocol @ (Frame::Attach(_)
            | Frame::Event { .. }
            | Frame::Session(..)
            | Frame::Pong(_)) => {
                let fault = ConnectionFault::UnexpectedFrame {
                    receiver: ProtocolPeer::Engine,
                    phase: ProtocolPhase::Attached,
                    actual: out_of_protocol.kind(),
                };
                crate::errln!("engine: {} — ending the session", fault.to_string());
                break SessionEnd::Corrupt;
            }
        }
    };

    // ── Teardown settle ────────────────────────────────────────────
    // Cancel the session scope and in-flight dispatch before waiting.
    scopes.end(RootCause::Cancelled);
    drop(run_tx);
    let settle_by = Instant::now() + SETTLE_TIMEOUT;
    wait_ended(settle_by, || worker.is_finished());
    if !worker.is_finished() || worker.join().is_err() || !workers.is_drained() {
        return OWN_FAILURE.get();
    }
    let sound = || !channel_fault.load(Ordering::SeqCst);
    let ended_well = match end {
        SessionEnd::Detached if sound() => {
            engine_send(&writer, &channel_fault, Frame::Session(SessionEvent::Ended));
            sound()
        }
        SessionEnd::Closed => sound(),
        _ => false,
    };
    if ended_well { 0 } else { OWN_FAILURE.get() }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
