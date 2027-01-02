//! `SocketTransport` against a peer the test plays over a socket pair.
use super::super::line::ROOM;
use super::*;
use crate::carrier::dispatch_to_report;
use crate::carrier::testkit::{Answers, foreign_frame};
use crate::path::EnginePath;
use crate::process::{CancelCause, SessionScope};
use crate::protocol::PROTOCOL_VERSION;
use crate::shell::runtime::{EventSink, SurfaceSink, Surfaced};
use crate::source::SourceOrigin;
use crate::test_helper::eventually;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

fn adopt(liveness: Liveness) -> (SocketTransport, channel::Channel) {
    let (front, back) = UnixStream::pair().unwrap();
    let transport = SocketTransport::adopt(front, liveness).unwrap();
    (transport, channel::Channel::from_stream(back))
}

fn quiet() -> (SocketTransport, channel::Channel) {
    adopt(Liveness::default())
}

fn probed_every(interval: u64, deadline: u64) -> (SocketTransport, channel::Channel, u32) {
    let deadline = Duration::from_millis(deadline);
    let liveness = Liveness {
        interval: Duration::from_millis(interval),
        deadline,
        patience: deadline,
    };
    let (transport, peer) = adopt(liveness);
    (transport, peer, liveness.probes())
}

/// The heartbeat starts once the attach is written.
fn attach(transport: &SocketTransport) {
    let root = || EnginePath::Host("/".into());
    transport.attach(Attach::new("repl", root()));
}

fn closed(cause: ConnectionClosed) -> Disconnect {
    Disconnect::Lost(ConnectionFailure::Closed(cause))
}

fn closing_cause(transport: &SocketTransport) -> Disconnect {
    eventually(WAIT, || transport.disconnect_cause()).expect("a recorded cause")
}

fn run() -> Run {
    Run::captured("1", SourceOrigin::named("<test>"))
}

#[test]
fn detach_requires_teardown_acknowledgment_not_eof() {
    for acknowledge in [false, true] {
        let (transport, mut peer) = quiet();
        let peer = std::thread::spawn(move || {
            assert!(matches!(peer.read_frame().unwrap(), Some(Frame::Attach(_))));
            // The engine watches for silence from its first ping on.
            assert!(matches!(peer.read_frame().unwrap(), Some(Frame::Ping(_))));
            peer.write_frame(Frame::Session(SessionEvent::Attached))
                .unwrap();
            assert!(matches!(peer.read_frame().unwrap(), Some(Frame::Detach)));
            if acknowledge {
                peer.write_frame(Frame::Session(SessionEvent::Ended))
                    .unwrap();
            }
        });
        attach(&transport);
        transport.await_attached(None).unwrap();
        assert_eq!(transport.end(None).is_ok(), acknowledge);
        peer.join().unwrap();
    }
}

#[test]
fn a_dropped_transport_records_the_drop_and_leaves_no_owner_of_its_line() {
    let (transport, _peer, _) = probed_every(1, 1_000);
    attach(&transport);
    let line = Arc::downgrade(&transport.line);
    let disconnected = transport.endpoint.disconnected.clone();
    drop(transport);
    assert_eq!(
        disconnected.cause(),
        Some(closed(ConnectionClosed::TransportDropped))
    );
    let released = eventually(WAIT, || line.upgrade().is_none().then_some(()));
    assert!(released.is_some(), "a thread holds the line past its end");
}

#[test]
fn a_watcher_hears_that_a_link_ends_but_nothing_of_a_dropped_transport() {
    let watched = |transport: &SocketTransport| {
        let (tell, told) = mpsc::channel();
        transport.watch(move |hearing| tell.send(hearing).unwrap());
        told
    };
    let (transport, peer) = quiet();
    let told = watched(&transport);
    drop(peer);
    assert_eq!(
        [(); 2].map(|()| told.recv_timeout(WAIT)),
        [Ok(Hearing::Heard), Ok(Hearing::Ended)]
    );
    let late = watched(&transport);
    assert_eq!(late.iter().collect::<Vec<_>>(), [Hearing::Ended]);
    let (transport, _peer) = quiet();
    let told = watched(&transport);
    drop(transport);
    assert_eq!(told.iter().collect::<Vec<_>>(), [Hearing::Heard]);
}

#[test]
fn no_ping_precedes_the_attach_handshake() {
    let (transport, mut peer, _) = probed_every(1, 1_000);
    std::thread::sleep(Duration::from_millis(20));
    attach(&transport);
    assert!(matches!(peer.read_frame().unwrap(), Some(Frame::Attach(_))));
}

#[test]
fn a_ponging_peer_keeps_the_session_alive_past_the_deadline() {
    let (transport, mut peer, probes) = probed_every(5, 100);
    attach(&transport);
    let mut pings = 0;
    while pings <= probes {
        if let Frame::Ping(n) = peer.read_frame().unwrap().expect("a living session") {
            peer.write_frame(Frame::Pong(n)).unwrap();
            pings += 1;
        }
    }
    assert_eq!(transport.disconnect_cause(), None);
}

/// Inside a frame as between two.
#[test]
fn a_peer_without_a_byte_for_the_deadline_is_condemned() {
    use std::io::Write as _;
    let header = [PROTOCOL_VERSION.to_le_bytes(), 9u32.to_le_bytes()].concat();
    for begun in [&b""[..], &header[..2], &[&header[..], b"{"].concat()] {
        let (front, mut back) = UnixStream::pair().unwrap();
        let liveness = Liveness {
            interval: Duration::from_millis(2),
            deadline: Duration::from_millis(20),
            patience: Duration::from_millis(20),
        };
        let transport = SocketTransport::adopt(front, liveness).unwrap();
        attach(&transport);
        back.write_all(begun).unwrap();
        let silent = ConnectionFailure::Silent(liveness.deadline);
        assert_eq!(closing_cause(&transport), Disconnect::Lost(silent));
    }
}

/// A link so slow that one frame takes many deadlines is alive.
#[test]
fn a_frame_that_trickles_in_is_a_sign_of_life() {
    use std::io::Write as _;
    let (front, mut back) = UnixStream::pair().unwrap();
    let liveness = Liveness {
        interval: Duration::from_millis(100),
        deadline: Duration::from_secs(1),
        patience: Duration::from_secs(1),
    };
    let transport = SocketTransport::adopt(front, liveness).unwrap();
    attach(&transport);
    let mut whole = Vec::new();
    let attached = encode(Frame::Session(SessionEvent::Attached)).unwrap();
    crate::protocol::frame::put(&mut whole, &attached).unwrap();
    let pause = 3 * liveness.deadline / 2 / u32::try_from(whole.len()).unwrap();
    for byte in whole {
        back.write_all(&[byte]).unwrap();
        std::thread::sleep(pause);
    }
    assert_eq!(transport.await_attached(None), Ok(()));
    assert_eq!(transport.disconnect_cause(), None);
}

// ── Over a silent engine ──────────────────────────────────────────────

/// Silent after a few milliseconds, and never lost.
fn patient() -> (SocketTransport, channel::Channel) {
    let (transport, peer, _) = probed_every(5, 3_600_000);
    attach(&transport);
    (transport, peer)
}

/// The next frame that is not of the heartbeat, which is answered for as long.
fn heard(peer: &mut channel::Channel) -> Frame {
    loop {
        match peer.read_frame().unwrap().expect("a living front end") {
            Frame::Ping(seq) => peer.write_frame(Frame::Pong(seq)).unwrap(),
            frame => return frame,
        }
    }
}

/// Read until the dispatch, and give its id.
fn dispatched(peer: &mut channel::Channel) -> DispatchId {
    loop {
        if let Frame::Dispatch { id, .. } = heard(peer) {
            return id;
        }
    }
}

/// A question of a worker or a stage.
fn asks(peer: &mut channel::Channel, id: EnquiryId, run: Option<DispatchId>) {
    let request = FOValue::Unit;
    let asked = SessionEvent::Enquiry { id, run, request };
    peer.write_frame(Frame::Session(asked)).unwrap();
}

#[derive(Default)]
struct SurfaceLog(Arc<Heard>);

#[derive(Default)]
struct Heard(Mutex<Vec<Surfaced>>);

impl EventSink for Heard {
    fn emit(&self, value: Surfaced, _: &Scope) {
        self.0.lock().unwrap().push(value);
    }
}

impl Host for SurfaceLog {
    fn listener(&self) -> SurfaceSink {
        self.0.clone()
    }
    fn enquire(&mut self, _: FOValue, _: &Scope) -> Result<FOValue, Error> {
        Ok(FOValue::Unit)
    }
}

/// The report that a stopped wait left due is what the next dispatch and the next probe wait
/// for, and nothing else of that run is heard any more.
#[test]
fn a_stop_ends_the_wait_for_a_silent_engine_and_the_next_request_waits_for_its_report() {
    let (transport, mut peer) = patient();
    assert!(matches!(heard(&mut peer), Frame::Attach(_)));
    let stop = SessionScope::default().child();
    let given_up = std::thread::scope(|threads| {
        let run = threads.spawn(|| dispatch_to_report(&transport, run(), &mut (), &stop));
        let Frame::Dispatch { id, .. } = heard(&mut peer) else {
            panic!("expected the dispatch")
        };
        stop.cancel(CancelCause::Interrupted);
        let given_up = run.join().unwrap();
        assert!(matches!(
            heard(&mut peer),
            Frame::Strike { dispatch, cause: CancelCause::Interrupted }
                if dispatch == id
        ));
        assert!(matches!(
            given_up,
            Err(DispatchLoss::InFlight(WaitError::GivenUp(_)))
        ));
        id
    });
    assert!(matches!(
        transport.probe(&Probe::Cwd, Some(&stop)),
        Err(ProbeError::Unanswered(WaitError::GivenUp(_)))
    ));
    assert_eq!(transport.disconnect_cause(), None);

    let value = |value| FOValue::Int { value };
    let mut told = SurfaceLog::default();
    std::thread::scope(|threads| {
        let next = threads.spawn(|| {
            let fresh = SessionScope::default().child();
            let report = dispatch_to_report(&transport, run(), &mut told, &fresh);
            (report, transport.probe(&Probe::Cwd, Some(&fresh)))
        });
        let refused = |why| Report::refused(Reason::raised(std::num::NonZeroU8::MIN, why));
        let last = |peer: &mut channel::Channel, id, surfaced, event| {
            let surface = Event::Surface(Surfaced::Script(value(surfaced)));
            peer.write_frame(Frame::Event { id, event: surface })
                .unwrap();
            // Nothing follows on the heartbeat until the last event.
            let mut later = 0;
            while later < 2 {
                later += u32::from(!peer.poll_readable(Some(Duration::ZERO)).unwrap());
                assert!(matches!(peer.read_frame().unwrap(), Some(Frame::Ping(_))));
            }
            peer.write_frame(Frame::Event { id, event }).unwrap();
        };
        last(&mut peer, given_up, 1, Event::Report(refused("late")));
        let Frame::Dispatch { id, .. } = heard(&mut peer) else {
            panic!("expected the next dispatch")
        };
        last(&mut peer, id, 2, Event::Report(refused("next")));
        let Frame::Probe { id, .. } = heard(&mut peer) else {
            panic!("expected the probe")
        };
        let reading = Event::Reading(Ok(value(3)));
        peer.write_frame(Frame::Event { id, event: reading })
            .unwrap();
        let (report, reading) = next.join().unwrap();
        assert_eq!(report, Ok(refused("next")));
        assert_eq!(reading, Ok(value(3)));
    });
    assert_eq!(*told.0.0.lock().unwrap(), [Surfaced::Script(value(2))]);
}

/// It tells without end of what it was asked and of what it was not, and never gets done: a
/// stop, an attach, an end and a probe that nobody can stop wait for no longer than the patience.
#[test]
fn no_wait_goes_on_for_ever_over_an_engine_that_is_heard() {
    let liveness = Liveness {
        interval: Duration::from_millis(5),
        deadline: Duration::from_hours(1),
        patience: Duration::from_millis(100),
    };
    let (transport, mut peer) = adopt(liveness);
    let mut babbling = peer.try_clone().unwrap();
    let asked = std::sync::atomic::AtomicU64::new(0);
    let order = std::sync::atomic::Ordering::SeqCst;
    let waits = std::thread::scope(|threads| {
        threads.spawn(|| {
            let mut babble = || {
                let id = DispatchId(asked.load(order));
                let event = Event::Surface(Surfaced::Script(FOValue::Unit));
                babbling.write_frame(Frame::Event { id, event })
            };
            while babble().is_ok() {}
        });
        threads.spawn(|| {
            while let Ok(Some(frame)) = peer.read_frame() {
                if let Frame::Dispatch { id, .. } = frame {
                    asked.store(id.0, order);
                }
            }
        });
        attach(&transport);
        let attached = transport.await_attached(None).err();
        let stop = SessionScope::default().child();
        stop.cancel(CancelCause::Interrupted);
        let run = match dispatch_to_report(&transport, run(), &mut (), &stop) {
            Err(DispatchLoss::InFlight(why)) => Some(why),
            _ => None,
        };
        let probed = match transport.probe(&Probe::Cwd, None) {
            Err(ProbeError::Unanswered(why)) => Some(why),
            _ => None,
        };
        let ended = transport.end(None).err();
        // On macOS only the socket's close ends a write that waits for its reader.
        drop(transport);
        [attached, run, probed, ended]
    });
    for wait in waits {
        assert!(
            matches!(wait, Some(WaitError::GivenUp(spent)) if spent >= liveness.patience),
            "{wait:?}"
        );
    }
}

/// It is heard, but does not get done with what it was asked before.
#[test]
fn a_stop_ends_the_wait_for_a_busy_engine_before_anything_is_sent() {
    let (transport, mut peer) = quiet();
    attach(&transport);
    let stop = SessionScope::default().child();
    let earlier = DispatchId(u64::MAX);
    drop(
        (transport.line)
            .ask(
                earlier,
                Some(Duration::MAX),
                small(Frame::Ping(0)),
                None,
                None,
            )
            .unwrap(),
    );
    stop.cancel(CancelCause::Interrupted);
    assert!(matches!(
        dispatch_to_report(&transport, run(), &mut (), &stop),
        Err(DispatchLoss::NotSent(WaitError::GivenUp(_)))
    ));
    drop(transport);
    // The drop may cut the attach or a ping short, but no dispatch: the run is over.
    let mut frames = std::iter::from_fn(|| peer.read_frame().ok().flatten());
    assert!(frames.all(|f| !matches!(f, Frame::Dispatch { .. })));
}

#[test]
fn a_dispatch_stopped_before_the_silence_ends_is_never_sent() {
    let (transport, mut peer) = patient();
    let stop = SessionScope::default().child();
    let silent = || transport.line.silence().map(drop);
    eventually(WAIT, silent).expect("a silence");
    std::thread::scope(|threads| {
        let run = threads.spawn(|| dispatch_to_report(&transport, run(), &mut (), &stop));
        std::thread::sleep(Duration::from_millis(20));
        assert!(!run.is_finished(), "it waits for the engine to be heard");
        stop.cancel(CancelCause::Interrupted);
        assert!(matches!(
            run.join().unwrap(),
            Err(DispatchLoss::NotSent(WaitError::GivenUp(_)))
        ));
    });
    drop(transport);
    // The drop may cut a ping short, but no dispatch: the run is over.
    let frames = std::iter::from_fn(|| peer.read_frame().ok().flatten());
    let sent: Vec<_> = frames.filter(|f| !matches!(f, Frame::Ping(_))).collect();
    assert!(matches!(&sent[..], [Frame::Attach(_)]), "{sent:?}");
}

/// While its host is busy a run's events wait in a bounded queue. The reader then hears nothing,
/// which it does not take for the engine's silence.
#[test]
fn a_flood_of_events_waits_for_room_and_none_is_lost() {
    const EVENTS: usize = 20;
    /// Of which there is room for seven.
    const SIZE: usize = 8 << 20;
    struct Busy(mpsc::Receiver<()>, usize);
    impl Host for Busy {
        fn listener(&self) -> SurfaceSink {
            Arc::new(())
        }
        fn enquire(&mut self, _: FOValue, _: &Scope) -> Result<FOValue, Error> {
            if self.1 == 0 {
                self.0.recv().unwrap();
            }
            self.1 += 1;
            Ok(FOValue::Unit)
        }
    }
    let deadline = Duration::from_millis(500);
    let (transport, mut peer, _) = probed_every(50, 500);
    let (release, busy) = mpsc::channel();
    let mut host = Busy(busy, 0);
    let (begun, begins) = mpsc::channel();
    std::thread::scope(|threads| {
        let run = threads
            .spawn(|| dispatch_to_report(&transport, run(), &mut host, &SessionScope::default()));
        threads.spawn(move || {
            let Frame::Dispatch { id, .. } = heard(&mut peer) else {
                panic!("expected the dispatch")
            };
            let asked = Event::Enquiry {
                id: EnquiryId(1),
                request: FOValue::String {
                    value: "x".repeat(SIZE),
                },
            };
            let frame = encode(Frame::Event { id, event: asked }).unwrap();
            begun.send(()).unwrap();
            for _ in 0..EVENTS {
                peer.put(&frame).unwrap();
            }
            let report = Event::Report(Report::refused(Reason::raised(
                std::num::NonZeroU8::MIN,
                "done",
            )));
            peer.write_frame(Frame::Event { id, event: report })
                .unwrap();
            // Until the front end has gone.
            while let Ok(Some(_)) = peer.read_frame() {}
        });
        begins.recv().unwrap();
        let full = || (transport.line.held() + SIZE > ROOM).then_some(());
        let filled = eventually(Duration::from_secs(60), full);
        // From here on it is held to the deadline.
        attach(&transport);
        std::thread::sleep(3 * deadline);
        let (held, lost) = (transport.line.held(), transport.disconnect_cause());
        // What is asserted, once no thread waits for this one.
        release.send(()).unwrap();
        let report = run.join().unwrap();
        transport.disconnect(closed(ConnectionClosed::TransportDropped));
        assert!(filled.is_some() && held <= ROOM, "{held} bytes were held");
        assert_eq!(lost, None);
        assert!(report.is_ok(), "{report:?}");
    });
    assert_eq!(host.1, EVENTS);
}

#[test]
fn a_hangup_records_the_disconnect() {
    let (transport, peer) = quiet();
    drop(peer);
    let (front, back) = UnixStream::pair().unwrap();
    drop(back);
    let late = SocketTransport::adopt(front, Liveness::default()).unwrap();
    for transport in [transport, late] {
        assert_eq!(
            closing_cause(&transport),
            closed(ConnectionClosed::Eof(ProtocolPeer::Engine))
        );
    }
}

#[test]
fn a_session_frame_reaches_the_installed_session_host_with_no_dispatch() {
    struct Forwarding(Mutex<mpsc::Sender<Surfaced>>);
    impl SessionHost for Forwarding {
        fn deliver(&self, _: &Scope, ev: Surfaced) -> std::io::Result<()> {
            self.0.lock().unwrap().send(ev).unwrap();
            Ok(())
        }
    }
    let (transport, mut peer) = quiet();
    let (sender, delivered) = mpsc::channel();
    transport.set_session_host(Arc::new(Forwarding(Mutex::new(sender))));
    let ev = Surfaced::Script(FOValue::Int { value: 7 });
    peer.write_frame(Frame::Session(SessionEvent::Surface(ev.clone())))
        .unwrap();
    assert_eq!(delivered.recv_timeout(Duration::from_secs(5)), Ok(ev));
}

#[test]
fn a_refusal_from_the_engine_is_the_attach_verdict() {
    let unknown = ProtocolFailure::UnknownDefinition("repl".into());
    let refused = Fault::from(Error::new(unknown).with_hint("ask the host"));
    let (transport, mut peer) = quiet();
    peer.write_frame(Frame::Session(SessionEvent::Refused(refused.clone())))
        .unwrap();
    attach(&transport);
    assert_eq!(
        transport.await_attached(None),
        Err(WaitError::Disconnected(Disconnect::Refused(refused)))
    );
}

/// Whatever the engine of another version says: its refusal has that version's shape too.
#[test]
fn an_engine_of_another_version_is_refused_by_its_version() {
    use std::io::Write as _;
    let (front, mut back) = UnixStream::pair().unwrap();
    let transport = SocketTransport::adopt(front, Liveness::default()).unwrap();
    attach(&transport);
    back.write_all(&foreign_frame()).unwrap();
    let mismatch = ProtocolFailure::VersionMismatch {
        front: PROTOCOL_VERSION,
        engine: PROTOCOL_VERSION + 1,
    };
    let refused = Fault::from(Error::new(mismatch));
    assert_eq!(
        transport.await_attached(None),
        Err(WaitError::Disconnected(Disconnect::Refused(refused)))
    );
}

#[test]
fn an_unexpected_frame_is_faulted_by_its_phase_and_kind() {
    for phase in [ProtocolPhase::AwaitAttach, ProtocolPhase::Attached] {
        let (transport, mut peer) = quiet();
        if phase == ProtocolPhase::Attached {
            peer.write_frame(Frame::Session(SessionEvent::Attached))
                .unwrap();
        }
        peer.write_frame(Frame::Ping(1)).unwrap();
        let fault = ConnectionFault::UnexpectedFrame {
            receiver: ProtocolPeer::Frontend,
            phase,
            actual: crate::fact::FrameKind::Ping,
        };
        assert_eq!(
            closing_cause(&transport),
            Disconnect::Lost(ConnectionFailure::Faulted(fault))
        );
    }
}

#[test]
fn a_partial_frame_is_the_disconnect_cause() {
    use crate::fact::{FrameFailure, FramePart};
    use std::io::Write as _;
    let (front, mut back) = UnixStream::pair().unwrap();
    let transport = SocketTransport::adopt(front, Liveness::default()).unwrap();
    back.write_all(&[1, 0]).unwrap();
    back.shutdown(std::net::Shutdown::Write).unwrap();
    let partial = FrameFailure::Partial {
        part: FramePart::Header,
        got: 2u64.into(),
        expected: 8u64.into(),
    };
    assert_eq!(
        closing_cause(&transport),
        closed(ConnectionClosed::Frame(partial))
    );
}

/// The engine's refusal comes back naming the probe it refused.
#[test]
fn a_refused_probe_names_itself() {
    let (transport, mut peer) = quiet();
    let peer = std::thread::spawn(move || {
        let Some(Frame::Probe { id, probe }) = peer.read_frame().unwrap() else {
            panic!("expected a probe")
        };
        let event = Event::Reading(Err(ProbeFailure::Busy));
        peer.write_frame(Frame::Event { id, event }).unwrap();
        probe
    });
    let probe = Probe::PathBytes("/scratch".into());
    let cause = ProbeFailure::Busy;
    assert_eq!(
        transport.probe(&probe, None),
        Err(ProbeError::Rejected {
            probe: probe.clone(),
            cause
        })
    );
    assert_eq!(peer.join().unwrap(), probe);
}

/// A run's question and a worker's, over an engine that then says it ended, or nothing at all.
#[test]
fn the_end_stops_every_wait_and_returns_after_the_workers_threads() {
    for acknowledge in [false, true] {
        let (transport, mut peer) = adopt(Liveness {
            interval: Duration::from_millis(5),
            deadline: Duration::from_hours(1),
            patience: Duration::from_millis(100),
        });
        let (tell, told) = mpsc::channel();
        let (go, gone) = mpsc::channel::<()>();
        let gone = Arc::new(Mutex::new(gone));
        // Outlives its asker, until it is let go.
        let mut host = Answers(move |request, scope: &Scope| {
            tell.send(None).unwrap();
            tell.send(eventually(WAIT, || scope.cause())).unwrap();
            let _ = gone.lock().unwrap().recv();
            Ok(request)
        });
        transport.set_session_host(Arc::new(host.clone()));
        attach(&transport);
        let root = SessionScope::default();
        std::thread::scope(|threads| {
            threads.spawn(|| dispatch_to_report(&transport, run(), &mut host, &root));
            let id = dispatched(&mut peer);
            let (asked, request) = (EnquiryId(0), FOValue::Unit);
            let event = Event::Enquiry { id: asked, request };
            peer.write_frame(Frame::Event { id, event }).unwrap();
            asks(&mut peer, EnquiryId(1), None);
            let both = || [(); 2].map(|()| told.recv_timeout(2 * WAIT).unwrap());
            assert_eq!(both(), [None; 2]);
            if acknowledge {
                (peer.write_frame(Frame::Session(SessionEvent::Ended))).unwrap();
            }
            let ending = threads.spawn(|| transport.end(None));
            assert_eq!(both(), [Some(CancelCause::Cancelled); 2]);
            let early = ending.is_finished();
            drop(go);
            assert_eq!(ending.join().unwrap().is_ok(), acknowledge);
            assert!(!early, "a thread still answers a worker");
        });
    }
}

/// A stage or a loose worker asks, and then its engine says nothing more of its run.
#[test]
fn what_a_worker_asks_ends_with_its_run_or_as_it_withdraws() {
    for (wall, cause) in [
        (None, CancelCause::Interrupted),
        (Some(Duration::from_millis(50)), CancelCause::TimedOut),
        (None, CancelCause::Cancelled),
    ] {
        let loose = cause == CancelCause::Cancelled;
        let (transport, mut peer) = quiet();
        let (tell, told) = mpsc::channel();
        transport.set_session_host(Arc::new(Answers(move |request, scope: &Scope| {
            tell.send(None).unwrap();
            tell.send(eventually(WAIT, || scope.cause())).unwrap();
            Ok(request)
        })));
        attach(&transport);
        let within = SessionScope::default().child();
        std::thread::scope(|threads| {
            let run = Run { wall, ..run() };
            threads.spawn(|| dispatch_to_report(&transport, run, &mut (), &within));
            let run = dispatched(&mut peer);
            let id = EnquiryId(0);
            asks(&mut peer, id, (!loose).then_some(run));
            assert_eq!(told.recv_timeout(WAIT).unwrap(), None);
            if loose {
                peer.write_frame(Frame::Session(SessionEvent::Withdrawn(id)))
                    .unwrap();
            } else if wall.is_none() {
                within.cancel(cause);
            }
            let ended = told.recv_timeout(2 * WAIT).unwrap();
            transport.disconnect(closed(ConnectionClosed::TransportDropped));
            assert_eq!(ended, Some(cause));
        });
    }
}

#[test]
fn a_reader_panic_is_recorded() {
    struct Panicking;
    impl SessionHost for Panicking {
        fn deliver(&self, _: &Scope, _: Surfaced) -> std::io::Result<()> {
            panic!("test sink panicked");
        }
    }
    let (transport, mut peer) = quiet();
    transport.set_session_host(Arc::new(Panicking));
    peer.write_frame(Frame::Session(SessionEvent::Surface(Surfaced::Script(
        FOValue::Unit,
    ))))
    .unwrap();
    assert_eq!(
        closing_cause(&transport),
        closed(ConnectionClosed::ReaderThreadEnded)
    );
}

#[test]
fn a_dispatch_is_not_sent_once_disconnected_and_in_flight_once_written() {
    let dispatch = |transport: &SocketTransport| {
        dispatch_to_report(transport, run(), &mut (), &SessionScope::default())
    };
    let (transport, mut peer) = quiet();
    let cause = closed(ConnectionClosed::TransportDropped);
    transport.disconnect(cause.clone());
    assert_eq!(
        dispatch(&transport),
        Err(DispatchLoss::NotSent(WaitError::Disconnected(
            cause.clone()
        )))
    );
    assert_eq!(
        transport.probe(&Probe::Cwd, None),
        Err(ProbeError::Unanswered(WaitError::Disconnected(cause)))
    );
    assert!(peer.read_frame().unwrap().is_none(), "nothing was written");

    let (transport, mut peer) = quiet();
    let peer = std::thread::spawn(move || {
        let frame = peer.read_frame().unwrap();
        assert!(matches!(frame, Some(Frame::Dispatch { .. })));
    });
    let eof = WaitError::Disconnected(closed(ConnectionClosed::Eof(ProtocolPeer::Engine)));
    assert_eq!(dispatch(&transport), Err(DispatchLoss::InFlight(eof)));
    peer.join().unwrap();

    let (transport, mut peer) = quiet();
    let peer = std::thread::spawn(move || {
        let Some(Frame::Dispatch { id, .. }) = peer.read_frame().unwrap() else {
            panic!("expected the dispatch")
        };
        let event = Event::Reading(Ok(FOValue::Unit));
        peer.write_frame(Frame::Event { id, event }).unwrap();
        peer
    });
    let fault = ConnectionFailure::Faulted(ConnectionFault::ReadingForDispatch);
    let fault = WaitError::Disconnected(Disconnect::Lost(fault));
    assert_eq!(dispatch(&transport), Err(DispatchLoss::InFlight(fault)));
    peer.join().unwrap();
}
