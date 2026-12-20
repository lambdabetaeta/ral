//! Run an engine session over a framed socket.
//!
//! The first `Ping` arms a read deadline. On exit the reader cancels the
//! in-flight dispatch and session scope, then waits for the worker.

use std::collections::HashMap;
use std::os::unix::io::FromRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::data::FOValue;
use crate::engine::{DispatchEventSender, Engine, EngineDefinition, surface};
use crate::error::Error;
use crate::fact::Probe;
use crate::fact::{
    ConnectionFault, FrameFailure, ProbeFailure, ProtocolFailure, ProtocolOperation, ProtocolPeer,
    ProtocolPhase, Reason,
};
use crate::process::{POLL_SLICE, RootCause, Scope, wait_ended};
use crate::protocol::channel::{
    HOST_SILENCE_DEADLINE, WireChannel, WriteError, write_or_disconnect,
};
use crate::protocol::{
    Attach, DispatchId, EnquiryId, Event, Frame, FreshSession, Origin, Report, Run, SessionEvent,
    WireError,
};
use crate::shell::run::{ReportFault, RunRequest};
use crate::shell::runtime::{Break, DeferredSink, EnquiryHandler, Settled};
use crate::site::{Silent, site};
use crate::sync::LockExt;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// A write failure sets `wire_fault` before shutdown so the reader can
/// distinguish it from clean EOF. Oversized reports and readings are replaced
/// with a fault for the same dispatch.
fn engine_write(
    writer: &Mutex<WireChannel>,
    wire_fault: &AtomicBool,
    frame: Frame,
) -> Result<(), WriteError> {
    let record = |_: &std::io::Error| wire_fault.store(true, Ordering::SeqCst);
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
    match (write_or_disconnect(writer, frame, record), replaceable) {
        (Err(WriteError::Unencodable(e)), Some((id, reading))) => {
            let event = fault(reading, ReportFault::Unencodable(e));
            write_or_disconnect(writer, Frame::Event { id, event }, record)
        }
        (outcome, _) => outcome,
    }
}

/// Log and drop an unencodable frame when no reply can carry the error.
fn engine_send(writer: &Mutex<WireChannel>, wire_fault: &AtomicBool, frame: Frame) {
    let kind = frame.kind();
    if let Err(WriteError::Unencodable(e)) = engine_write(writer, wire_fault, frame) {
        crate::errln!(
            "engine: dropped a {} frame: {}",
            kind.describe(),
            e.describe()
        );
    }
}

/// Workers can settle after their dispatch ends, so send batches as `Frame::Session`.
struct ChannelDeferredSink {
    writer: Arc<Mutex<WireChannel>>,
    fault: Arc<AtomicBool>,
}

impl DeferredSink for ChannelDeferredSink {
    fn deliver(&self, batch: Vec<FOValue>) {
        engine_send(
            &self.writer,
            &self.fault,
            Frame::Session(SessionEvent::DeferredSurface(batch)),
        );
    }
}

/// Poll interval after the first heartbeat.
const TICK: Duration = Duration::from_secs(1);

/// Bound teardown if a run ignores cancellation. Process exit skips worker
/// destructors and can leave staged `.ral-write-` files behind.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Enquiry ids are session-wide so late answers cannot reach a later dispatch.
#[derive(Default)]
struct PendingEnquiries {
    next: AtomicU64,
    senders: Mutex<HashMap<EnquiryId, mpsc::SyncSender<Result<FOValue, WireError>>>>,
}

impl PendingEnquiries {
    fn answer(&self, eid: EnquiryId, answer: Result<FOValue, WireError>) {
        let sender = self.senders.lock_ignore_poison().remove(&eid);
        if let Some(tx) = sender {
            let _ = tx.send(answer);
        }
    }
}

/// Send a dispatch's enquiries and wait for answers or cancellation.
struct WireEnquiries {
    id: DispatchId,
    send_event: DispatchEventSender,
    pending: Arc<PendingEnquiries>,
}

impl EnquiryHandler for WireEnquiries {
    fn enquire(&self, req: FOValue, scope: &crate::process::Scope) -> Settled<FOValue> {
        let eid = EnquiryId(self.pending.next.fetch_add(1, Ordering::Relaxed));
        // Register before sending the enquiry so an immediate answer has a receiver.
        let (tx, rx) = mpsc::sync_channel(1);
        self.pending.senders.lock_ignore_poison().insert(eid, tx);

        if let Err(e) = (self.send_event)(
            self.id,
            Event::Enquiry {
                id: eid,
                request: req,
            },
        ) {
            self.pending.senders.lock_ignore_poison().remove(&eid);
            return Err(Error::new(Reason::Protocol(Box::new(match e {
                WriteError::Disconnected => ProtocolFailure::ConnectionLostDuringEnquiry,
                WriteError::Unencodable(cause) => ProtocolFailure::Unencodable {
                    operation: ProtocolOperation::Enquiry,
                    cause,
                },
            })))
            .into());
        }

        // The sender is removed only to answer or when this call returns.
        const ORPHANED: &str = "an enquiry lost its sender before receiving an answer";

        // A ready answer takes precedence over cancellation; check both before waiting.
        let raised = |e: WireError| Break::from(e.into_error());
        loop {
            match rx.try_recv() {
                Ok(answer) => return answer.map_err(raised),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => unreachable!("{ORPHANED}"),
            }
            if let Err(stop) = scope.poll() {
                self.pending.senders.lock_ignore_poison().remove(&eid);
                return Err(stop.into());
            }
            match rx.recv_timeout(POLL_SLICE) {
                Ok(answer) => return answer.map_err(raised),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => unreachable!("{ORPHANED}"),
            }
        }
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
        Event::Report(Report::refused(Reason::Protocol(Box::new(
            ProtocolFailure::Busy,
        ))))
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

/// Adopt the socket the front-end left on fd 3 and run the engine on it.
///
/// # Panics
/// Panics if the inherited wire channel cannot be cloned for the writer.
pub fn run_engine(definitions: &'static [EngineDefinition]) -> ! {
    // SAFETY: fd 3 is the socket inherited from the front-end
    let stream = unsafe { UnixStream::from_raw_fd(guest_abi::layout::ENGINE_FD) };
    // fd 3 survived exec into the engine. Set CLOEXEC before spawning any commands.
    if let Err(e) = rustix::io::fcntl_setfd(&stream, rustix::io::FdFlags::CLOEXEC) {
        crate::errln!("engine: failed to set CLOEXEC on the wire fd: {e}");
        site!(Silent::EngineAdoptExit, std::process::exit(1));
    }
    let reader_ch = WireChannel::from_stream(stream);
    site!(
        Silent::EngineSessionExit,
        std::process::exit(engine_session(
            reader_ch,
            definitions,
            HOST_SILENCE_DEADLINE,
            HOST_SILENCE_DEADLINE
        ))
    );
}

/// Restore process directories at single-threaded startup. A child inherits
/// its logical cwd from its marshalled parent.
fn restore_process_dirs(attach: &Attach) {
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
    let home = attach.engine.home.native();
    // Compare HOME in its native OS spelling before updating the process environment.
    if crate::host::var_os("HOME").as_deref() != Some(home.as_os_str()) {
        // SAFETY: single-threaded engine startup, no other threads
        unsafe {
            std::env::set_var("HOME", home);
        }
    }
}

/// Serve an engine session over an open channel.
///
/// Returns `0` after clean EOF or acknowledged detach, `1` after a refused
/// attach, protocol or I/O fault, or failed teardown.
///
/// # Panics
/// Panics if the wire channel cannot be cloned for the writer.
fn engine_session(
    reader_ch: WireChannel,
    definitions: &'static [EngineDefinition],
    silence: Duration,
    write_stall: Duration,
) -> i32 {
    let writer_ch = reader_ch.try_clone().expect("try_clone engine channel");
    writer_ch
        .set_write_deadline(write_stall)
        .expect("set write deadline on engine channel");
    let writer = Arc::new(Mutex::new(writer_ch));
    let wire_fault = Arc::new(AtomicBool::new(false));
    let mut reader_ch = reader_ch;

    let engine = match reader_ch.read_frame() {
        Ok(Some(Frame::Attach(attach))) => {
            restore_process_dirs(&attach);
            // Colour follows the front end's terminal settings.
            attach.engine.terminal.seat();
            match Engine::boot(definitions, attach) {
                Ok(engine) => engine,
                Err(refused) => {
                    crate::errln!("engine: {}", refused.plain());
                    engine_send(
                        &writer,
                        &wire_fault,
                        Frame::Session(SessionEvent::Refused(refused.into())),
                    );
                    return 1;
                }
            }
        }
        Ok(None) => return 0,
        Ok(Some(frame)) => {
            let fault = ConnectionFault::UnexpectedFrame {
                receiver: ProtocolPeer::Engine,
                phase: ProtocolPhase::AwaitAttach,
                actual: frame.kind(),
            };
            crate::errln!("engine: {}", fault.describe());
            return 1;
        }
        Err(e) => {
            crate::errln!("engine: read error awaiting attach: {e}");
            return 1;
        }
    };

    // Handle engine shutdown signals here; dispatch interrupts arrive as controls.
    let _signals = {
        let scopes = engine.scopes().clone();
        crate::process::forward_ambient(move |ambient| {
            if let crate::process::Ambient::Root(cause) = ambient {
                scopes.end(cause);
            }
        })
    };

    engine_send(&writer, &wire_fault, Frame::Session(SessionEvent::Attached));

    // Keep the scopes on the reader thread for controls and teardown.
    let scopes = engine.scopes().clone();
    let busy = Arc::new(AtomicBool::new(false));
    let workers = engine.shell.session.workers.clone();
    let (run_tx, run_rx) = mpsc::channel::<(Dispatch, WorkItem)>();
    let pending = Arc::new(PendingEnquiries::default());
    let send_event: DispatchEventSender = {
        let (writer, fault) = (writer.clone(), wire_fault.clone());
        Arc::new(move |id, event| engine_write(&writer, &fault, Frame::Event { id, event }))
    };

    // ── Worker thread: owns the engine ─────────────────────────────
    let worker = {
        let (send_event, pending) = (send_event.clone(), pending.clone());
        let deferred: Arc<dyn DeferredSink> = Arc::new(ChannelDeferredSink {
            writer: writer.clone(),
            fault: wire_fault.clone(),
        });
        std::thread::spawn(move || {
            let mut engine = engine;
            while let Ok((claim, item)) = run_rx.recv() {
                let id = claim.id;
                // `Shell::run` handles run panics. Also report panics in a probe
                // or while forming the report.
                let probing = matches!(item, WorkItem::Probe(_));
                let event = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match item {
                    WorkItem::Run(run, scope) => {
                        let enquiry = WireEnquiries {
                            id,
                            send_event: send_event.clone(),
                            pending: pending.clone(),
                        };
                        let request = RunRequest {
                            run: *run,
                            surface: Some(surface(id, send_event.clone())),
                            deferred: Some(deferred.clone()),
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

    let mut armed = false;
    // Count observed poll timeouts so guest suspension does not consume the deadline.
    let mut silent_ticks: u32 = 0;

    let end = loop {
        // Before the first ping, read without a silence deadline.
        let read = if armed {
            match reader_ch.poll_readable(Some(TICK)) {
                Ok(true) => reader_ch.read_frame(),
                Ok(false) => {
                    silent_ticks += 1;
                    if TICK.saturating_mul(silent_ticks) >= silence {
                        crate::errln!(
                            "engine: front-end silent for {}s; failing the in-flight run and exiting",
                            silence.as_secs()
                        );
                        break SessionEnd::Corrupt;
                    }
                    continue;
                }
                Err(e) => Err(FrameFailure::Io(crate::io::failure(&e)).into()),
            }
        } else {
            reader_ch.read_frame()
        };

        let frame = match read {
            Ok(Some(frame)) => frame,
            Ok(None) => break SessionEnd::Closed,
            Err(e) => {
                crate::errln!("engine: read error: {e}");
                break SessionEnd::Corrupt;
            }
        };
        // Every received frame resets the silence count.
        silent_ticks = 0;

        // A closed work channel means the request cannot be reported.
        match frame {
            Frame::Dispatch { id, run } => {
                if let Some(claim) = admit(id, false)
                    && run_tx
                        .send((claim, WorkItem::Run(run, scopes.open(id, None))))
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
            Frame::Answer { id, answer } => pending.answer(id, answer),
            Frame::Control(control) => scopes.apply(control),
            Frame::Detach => break SessionEnd::Detached,
            Frame::Ping(seq) => {
                armed = true;
                engine_send(&writer, &wire_fault, Frame::Pong(seq));
            }
            out_of_protocol @ (Frame::Attach(_)
            | Frame::Event { .. }
            | Frame::Session(..)
            | Frame::Pong(_)) => {
                let fault = ConnectionFault::UnexpectedFrame {
                    receiver: ProtocolPeer::Engine,
                    phase: ProtocolPhase::Attached,
                    actual: out_of_protocol.kind(),
                };
                crate::errln!("engine: {} — ending the session", fault.describe());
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
        return 1;
    }
    match end {
        SessionEnd::Detached if !wire_fault.load(Ordering::SeqCst) => {
            engine_send(&writer, &wire_fault, Frame::Session(SessionEvent::Ended));
            i32::from(wire_fault.load(Ordering::SeqCst))
        }
        SessionEnd::Closed if !wire_fault.load(Ordering::SeqCst) => 0,
        _ => 1,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod within_tests;

// The tests supply answers directly to the pending enquiries.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod wire_enquiry_tests {
    use super::*;
    use crate::process::{CancelCause, SessionScope};
    use crate::shell::runtime::Stop;

    fn enquiries_over(ours: WireChannel, id: u64) -> WireEnquiries {
        let (writer, fault) = (Mutex::new(ours), AtomicBool::new(false));
        WireEnquiries {
            id: DispatchId(id),
            send_event: Arc::new(move |id, event| {
                engine_write(&writer, &fault, Frame::Event { id, event })
            }),
            pending: Arc::default(),
        }
    }
    #[test]
    fn enquire_round_trips_through_the_rendezvous() {
        let (ours, mut peer) = WireChannel::pair().expect("socketpair");
        let enquiries = Arc::new(enquiries_over(ours, 7));

        let pending = enquiries.pending.clone();
        let front_end = std::thread::spawn(move || {
            let frame = peer.read_frame().expect("read").expect("open");
            let Frame::Event {
                id: did,
                event:
                    Event::Enquiry {
                        id: eid,
                        request: req,
                    },
            } = frame
            else {
                panic!("expected Event::Enquiry, got {frame:?}");
            };
            assert_eq!(did, DispatchId(7), "stamped with the in-flight dispatch");
            assert_eq!(req, FOValue::Int { value: 41 });
            pending.answer(eid, Ok(FOValue::Int { value: 42 }));
        });

        let answer =
            enquiries.enquire(FOValue::Int { value: 41 }, &SessionScope::default().child());
        front_end.join().expect("front-end thread");
        assert_eq!(answer.expect("answered"), FOValue::Int { value: 42 });
        assert!(
            enquiries.pending.senders.lock().unwrap().is_empty(),
            "an answered enquiry is deregistered"
        );
    }

    fn is_cancelled_stop(br: &Break) -> bool {
        matches!(
            br,
            Break::Escape(crate::shell::runtime::Escape::Stopped(Stop {
                cause: CancelCause::Cancelled,
                ..
            }))
        )
    }

    fn unanswered_enquiries() -> (WireEnquiries, WireChannel) {
        let (ours, peer) = WireChannel::pair().expect("socketpair");
        (enquiries_over(ours, 1), peer)
    }

    /// Cancelling a pending enquiry wakes it at the next poll and deregisters it.
    #[test]
    fn cancel_wakes_a_parked_enquiry() {
        let (enquiries, _peer) = unanswered_enquiries();
        let scope = SessionScope::default().child();

        // Allow `enquire` time to park before cancelling.
        let lead = POLL_SLICE * 2;
        let started = std::time::Instant::now();
        let canceller = {
            let scope = scope.clone();
            std::thread::spawn(move || {
                std::thread::sleep(lead);
                scope.cancel(CancelCause::Cancelled);
            })
        };

        let stop = enquiries
            .enquire(FOValue::Unit, &scope)
            .expect_err("cancelled");
        let waited = started.elapsed();
        canceller.join().expect("canceller thread");

        assert!(is_cancelled_stop(&stop), "{stop:?}");
        assert!(
            waited >= lead,
            "the enquiry parked until the cancel: {waited:?}"
        );
        assert!(
            enquiries.pending.senders.lock().unwrap().is_empty(),
            "a cancelled enquiry is deregistered"
        );

        enquiries.pending.answer(EnquiryId(0), Ok(FOValue::Unit));
        assert!(enquiries.pending.senders.lock().unwrap().is_empty());
    }

    /// An enquiry raised under an already-cancelled scope answers at once: it
    /// checks the cancel before it parks.
    #[test]
    fn cancel_before_the_enquiry_never_parks() {
        let (enquiries, _peer) = unanswered_enquiries();
        let scope = SessionScope::default().child();
        scope.cancel(CancelCause::Cancelled);

        let stop = enquiries
            .enquire(FOValue::Unit, &scope)
            .expect_err("cancelled");

        assert!(is_cancelled_stop(&stop), "{stop:?}");
        assert!(
            enquiries.pending.senders.lock().unwrap().is_empty(),
            "a cancelled enquiry is deregistered"
        );
    }

    #[test]
    fn an_answer_already_in_hand_outranks_cancellation() {
        let pending = Arc::new(PendingEnquiries::default());
        let enquiries = WireEnquiries {
            id: DispatchId(1),
            pending: pending.clone(),
            send_event: {
                let pending = pending.clone();
                Arc::new(move |_, event| {
                    let Event::Enquiry { id: eid, .. } = event else {
                        panic!("expected an enquiry event");
                    };
                    pending.answer(eid, Ok(FOValue::Int { value: 42 }));
                    Ok(())
                })
            },
        };
        let scope = SessionScope::default().child();
        scope.cancel(CancelCause::Cancelled);

        assert_eq!(
            enquiries
                .enquire(FOValue::Unit, &scope)
                .expect("already answered"),
            FOValue::Int { value: 42 }
        );
        assert!(pending.senders.lock().unwrap().is_empty());
    }

    #[test]
    fn late_answer_for_a_dead_id_is_dropped() {
        let (enquiries, _peer) = unanswered_enquiries();
        enquiries.pending.answer(EnquiryId(99), Ok(FOValue::Unit));
        assert!(
            enquiries.pending.senders.lock().unwrap().is_empty(),
            "an unknown id must not register an enquiry"
        );
    }
}

// Engine-session tests hold `REQUEST_SERIAL` to exclude concurrent signal
// tests and `env_guard` from attach through join because startup restores HOME.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod engine_session_tests {
    use super::*;
    use crate::fact::ExitCode as _;
    use crate::host::test_support::env_guard;
    use crate::path::EnginePath;
    use crate::process::CancelCause;
    use crate::process::cancel::REQUEST_SERIAL;
    use crate::protocol::Control;
    use crate::protocol::Ran;

    const WAIT: Duration = Duration::from_secs(20);

    static DEFINITIONS: &[EngineDefinition] = &[crate::carrier::testkit::definition(
        "test",
        |_| {
            crate::shell::boot::boot_runtime(
                crate::io::terminal::TerminalState::default(),
                crate::shell::boot::BakedPrelude::runtime(),
                &crate::shell::boot::HostSurface::default(),
            )
        },
        |_, _| Ok(None),
    )];

    #[test]
    fn every_wire_enquiry_report_claims_engine_provenance_without_reclassifying_the_reason() {
        use crate::carrier::testkit::{assert_enquiry_report, host_error};
        use crate::carrier::{Host as EnquiryHost, WireTransport, dispatch_to_report};
        use crate::protocol::channel::Liveness;
        use crate::test_helper::reason_families;
        struct Refuser(Error);
        impl EnquiryHost for Refuser {
            fn surface(&mut self, _: &FOValue) {}
            fn enquire(&mut self, _: FOValue) -> Result<FOValue, Error> {
                Err(self.0.clone())
            }
        }
        static ASK: [EngineDefinition; 1] = [crate::carrier::testkit::definition(
            "ask",
            crate::carrier::testkit::enquiring_runtime,
            |_, _| Ok(None),
        )];
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let (front, back) = crate::process::cloexec_socketpair().unwrap();
        let worker = std::thread::spawn(move || {
            engine_session(
                WireChannel::from_stream(back),
                &ASK,
                HOST_SILENCE_DEADLINE,
                HOST_SILENCE_DEADLINE,
            )
        });
        let transport = WireTransport::adopt(front, Liveness::default()).unwrap();
        transport.attach(attach("ask"));
        transport.await_attached().unwrap();
        for reason in reason_families() {
            let report = dispatch_to_report(
                &transport,
                Run::captured("ask-host", crate::source::SourceOrigin::named("engine.ral")),
                &mut Refuser(host_error(reason.clone())),
                None,
            )
            .unwrap();
            assert_enquiry_report(&report, &reason);
        }
        transport.end().unwrap();
        assert_eq!(worker.join().unwrap(), 0);
    }

    /// `seen` holds the frames read past while awaiting a particular one, so a
    /// later await can still find them.
    struct Host {
        ch: WireChannel,
        /// The host's own end, kept to half-close: the engine reads EOF while
        /// its reports can still cross.
        end: UnixStream,
        seen: Vec<Frame>,
        engine: std::thread::JoinHandle<i32>,
    }

    fn start() -> Host {
        start_with(HOST_SILENCE_DEADLINE, HOST_SILENCE_DEADLINE)
    }

    fn start_with(silence: Duration, write_stall: Duration) -> Host {
        let mut host = unattached(silence, write_stall);
        host.send(Frame::Attach(attach("test")));
        host
    }

    /// An engine session awaiting its first frame.
    fn unattached(silence: Duration, write_stall: Duration) -> Host {
        let (host_end, engine_end) = crate::process::cloexec_socketpair().expect("socketpair");
        let end = host_end.try_clone().expect("dup the host's end");
        let engine_ch = WireChannel::from_stream(engine_end);
        let engine = std::thread::spawn(move || {
            engine_session(engine_ch, DEFINITIONS, silence, write_stall)
        });
        Host {
            ch: WireChannel::from_stream(host_end),
            end,
            seen: Vec::new(),
            engine,
        }
    }

    fn attach(definition: &str) -> Attach {
        Attach::new(
            definition,
            EnginePath::Host(std::env::current_dir().expect("test cwd")),
            EnginePath::Host(
                std::env::var_os("HOME").map_or_else(|| "/".into(), std::path::PathBuf::from),
            ),
        )
    }

    impl Host {
        fn send(&mut self, frame: Frame) {
            self.ch.write_frame(frame).expect("write to engine");
        }

        fn dispatch(&mut self, id: u64, src: &str) {
            self.send(Frame::Dispatch {
                id: DispatchId(id),
                run: Box::new(crate::protocol::Run::captured(
                    src,
                    crate::source::SourceOrigin::named("<test>"),
                )),
            });
        }

        /// Buffer unmatched frames for later waits.
        fn await_frame(&mut self, pred: impl Fn(&Frame) -> bool) -> Frame {
            if let Some(i) = self.seen.iter().position(&pred) {
                return self.seen.remove(i);
            }
            let deadline = Instant::now() + WAIT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(
                    self.ch.poll_readable(Some(left)).expect("poll engine"),
                    "awaited frame must arrive within {WAIT:?}; buffered: {:?}",
                    self.seen
                );
                let frame = self
                    .ch
                    .read_frame()
                    .expect("read from engine")
                    .expect("engine hung up mid-await");
                if pred(&frame) {
                    return frame;
                }
                self.seen.push(frame);
            }
        }

        fn report(&mut self, id: u64) -> Report {
            let frame = self.await_frame(
                |f| matches!(f, Frame::Event { id: d, event: Event::Report(_) } if *d == DispatchId(id)),
            );
            let Frame::Event {
                event: Event::Report(report),
                ..
            } = frame
            else {
                unreachable!("await_frame matched a Report");
            };
            report
        }

        fn reading(&mut self, id: u64) -> Result<FOValue, ProbeFailure> {
            let frame = self.await_frame(
                |f| matches!(f, Frame::Event { id: d, event: Event::Reading(_) } if *d == DispatchId(id)),
            );
            let Frame::Event {
                event: Event::Reading(answer),
                ..
            } = frame
            else {
                unreachable!("await_frame matched a Reading");
            };
            answer
        }

        fn run(&mut self, id: u64, src: &str) -> Report {
            self.dispatch(id, src);
            self.report(id)
        }

        fn cancel(&mut self, id: u64) {
            self.send(Frame::Control(Control::Strike {
                dispatch: DispatchId(id),
                cause: CancelCause::Cancelled,
            }));
        }

        fn hang_up_and_join(self) -> i32 {
            self.end
                .shutdown(std::net::Shutdown::Write)
                .expect("half-close the host's end");
            self.engine.join().expect("engine thread")
        }
    }

    fn ran_int(report: &Report) -> i64 {
        match report {
            Report::Ran(Ran {
                ending: crate::protocol::Ending::Ok(FOValue::Int { value }),
                ..
            }) => *value,
            other => panic!("expected Ran Ok Int, got {other:?}"),
        }
    }

    fn is_engine_busy(report: &Report) -> bool {
        matches!(report, Report::Static { rendered, .. } if rendered.contains(&ProtocolFailure::Busy.describe()))
    }

    #[test]
    fn detach_acknowledges_engine_and_loose_worker_teardown() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start();
        host.run(1, "let h = spawn { /bin/sleep 30 }");
        host.send(Frame::Detach);
        host.await_frame(|f| matches!(f, Frame::Session(SessionEvent::Ended)));
        assert_eq!(host.engine.join().unwrap(), 0);
    }

    #[test]
    fn a_first_frame_other_than_attach_ends_the_session_with_one() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = unattached(HOST_SILENCE_DEADLINE, HOST_SILENCE_DEADLINE);
        host.send(Frame::Ping(1));
        assert_eq!(host.engine.join().expect("engine thread"), 1);
    }

    #[test]
    fn eof_before_attach_ends_the_session_cleanly() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        assert_eq!(
            unattached(HOST_SILENCE_DEADLINE, HOST_SILENCE_DEADLINE).hang_up_and_join(),
            0
        );
    }

    /// A version mismatch and an unknown definition are both boot failures.
    #[test]
    fn a_failed_boot_is_answered_refused_and_exits_one() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut skewed = attach("test");
        skewed.engine.proto_version += 1;
        for attach in [skewed, attach("no-such-definition")] {
            let mut host = unattached(HOST_SILENCE_DEADLINE, HOST_SILENCE_DEADLINE);
            host.send(Frame::Attach(attach));
            host.await_frame(|f| matches!(f, Frame::Session(SessionEvent::Refused(_))));
            assert_eq!(host.engine.join().expect("engine thread"), 1);
        }
    }

    /// An active dispatch makes both a dispatch and a probe report busy.
    #[test]
    fn busy_refuses_a_second_dispatch_and_a_probe() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start();
        host.dispatch(1, "/bin/sleep 15");
        assert!(is_engine_busy(&host.run(2, "$[1 + 1]")));
        host.send(Frame::Probe {
            id: DispatchId(3),
            probe: Probe::Cwd,
        });
        assert_eq!(host.reading(3), Err(ProbeFailure::Busy));
        assert_eq!(host.hang_up_and_join(), 0, "teardown cancels the sleep");
    }

    /// Cancel immediately after dispatch. The scope must exist before the worker
    /// starts; the report deadline is shorter than the sleep.
    #[test]
    fn cancel_settles_an_in_flight_run_promptly() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start();
        host.dispatch(1, "/bin/sleep 30");
        host.cancel(1);
        host.report(1);
        assert_eq!(host.hang_up_and_join(), 0);
    }

    /// An interrupt ends the named dispatch and leaves the session usable.
    #[test]
    fn an_interrupt_unwinds_the_run_it_names() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start();
        host.dispatch(1, "/bin/sleep 30");
        host.send(Frame::Control(Control::Strike {
            dispatch: DispatchId(1),
            cause: CancelCause::Interrupted,
        }));
        let report = host.report(1);
        assert!(
            matches!(&report, Report::Ran(Ran { ending, .. }) if ending.code() == 130),
            "an interrupted run reports 130, got {report:?}"
        );
        assert_eq!(ran_int(&host.run(2, "$[1 + 1]")), 2, "the session lives on");
        assert_eq!(host.hang_up_and_join(), 0);
    }

    /// A SIGTERM ends the wire engine's session: the root request latches, so
    /// the run started after it is cancelled too.
    #[test]
    fn a_process_terminate_ends_the_wire_engines_session() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start();
        assert_eq!(ran_int(&host.run(1, "$[1 + 1]")), 2);
        crate::process::request_root_cancel(RootCause::Terminated);
        let report = host.run(2, "/bin/sleep 30");
        crate::process::cancel::clear_root_request();
        assert!(
            matches!(&report, Report::Ran(Ran { ending, .. }) if ending.code() == 143),
            "a terminated run reports 143, got {report:?}"
        );
        assert_eq!(host.hang_up_and_join(), 0);
    }

    #[test]
    fn deferred_batch_crosses_as_a_session_frame() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start();
        host.run(1, "let h = spawn { /bin/sleep 1 }");
        let frame =
            host.await_frame(|f| matches!(f, Frame::Session(SessionEvent::DeferredSurface(_))));
        let Frame::Session(SessionEvent::DeferredSurface(batch)) = frame else {
            unreachable!("await_frame matched a deferred batch");
        };
        match batch.last() {
            Some(FOValue::Variant { label, .. }) if label == "done" => {}
            other => panic!("expected the batch to end in a `done` record, got {other:?}"),
        }
        assert_eq!(host.hang_up_and_join(), 0);
    }

    /// A surface write that stalls past `write_stall` ends the session with
    /// status `1` even if the front end continues to send pings.
    #[test]
    fn a_front_end_that_stops_reading_is_treated_as_dead() {
        let _g = REQUEST_SERIAL.lock();
        let _env = env_guard();
        let mut host = start_with(Duration::from_millis(500), Duration::from_millis(300));
        host.send(Frame::Ping(1));

        let payload = "x".repeat(4 * 1024 * 1024);
        host.dispatch(1, &format!("let big = \"{payload}\"\nsurface `data $big\n"));

        // Leave the socket open and stop reading so the surface write stalls.
        let deadline = Instant::now() + WAIT;
        while !host.engine.is_finished() {
            assert!(
                Instant::now() < deadline,
                "engine_session must return once its surface write stalls past its write_stall"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let code = host.engine.join().expect("engine thread");
        assert_eq!(
            code, 1,
            "a front-end that stopped reading must exit 1, not the clean hang-up's 0"
        );
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod typed_fault_tests {
    use super::*;
    use crate::fact::FrameTooLarge;

    fn encoding() -> FrameTooLarge {
        FrameTooLarge {
            actual: u64::MAX.into(),
            limit: 256u64.into(),
        }
    }

    #[test]
    fn enquiry_send_failure_distinguishes_lost_connection_from_encoding_refusal() {
        let expected = [
            ProtocolFailure::ConnectionLostDuringEnquiry,
            ProtocolFailure::Unencodable {
                operation: ProtocolOperation::Enquiry,
                cause: encoding(),
            },
        ];
        for (unencodable, cause) in [false, true].into_iter().zip(expected) {
            let enquiries = WireEnquiries {
                id: DispatchId(1),
                pending: Arc::default(),
                send_event: Arc::new(move |_, _| {
                    Err(if unencodable {
                        WriteError::Unencodable(encoding())
                    } else {
                        WriteError::Disconnected
                    })
                }),
            };
            let Err(Break::Error(error)) = enquiries.enquire(
                FOValue::Unit,
                &crate::process::SessionScope::default().child(),
            ) else {
                panic!("send failure is not cancellation");
            };
            assert_eq!(error.reason, Reason::Protocol(Box::new(cause)));
            assert!(enquiries.pending.senders.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn wire_enquiry_refusals_preserve_reasons_and_normalize_reports() {
        use crate::carrier::testkit::{assert_normalized, host_error};
        use crate::test_helper::reason_families;
        for reason in reason_families() {
            let original = host_error(reason);
            let wire = WireError::from(original.clone());
            let pending = Arc::new(PendingEnquiries::default());
            let enquiries = WireEnquiries {
                id: DispatchId(1),
                pending: pending.clone(),
                send_event: Arc::new(move |_, event| {
                    let Event::Enquiry { id: eid, .. } = event else {
                        panic!("enquiry")
                    };
                    pending.answer(eid, Err(wire.clone()));
                    Ok(())
                }),
            };
            let scope = crate::process::SessionScope::default().child();
            scope.cancel(crate::process::CancelCause::Cancelled);
            let Err(Break::Error(error)) = enquiries.enquire(FOValue::Unit, &scope) else {
                panic!("a ready refusal outranks a pending cancel");
            };
            assert_normalized(&original, &error);
            assert!(enquiries.pending.senders.lock().unwrap().is_empty());
        }
    }
}
