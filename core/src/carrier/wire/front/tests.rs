//! `WireTransport` against a peer the test plays over a socket pair.
use super::*;
use crate::path::EnginePath;
use crate::protocol::PROTOCOL_VERSION;
use crate::source::SourceOrigin;
use std::os::unix::net::UnixStream;

fn adopt(liveness: Liveness) -> (WireTransport, WireChannel) {
    let (front, back) = UnixStream::pair().unwrap();
    let transport = WireTransport::adopt(front, liveness).unwrap();
    (transport, WireChannel::from_stream(back))
}

fn quiet() -> (WireTransport, WireChannel) {
    adopt(Liveness::default())
}

fn probed_every(interval: u64, deadline: u64) -> (WireTransport, WireChannel, u32) {
    let liveness = Liveness {
        interval: Duration::from_millis(interval),
        deadline: Duration::from_millis(deadline),
    };
    let (transport, peer) = adopt(liveness);
    (transport, peer, liveness.probes())
}

/// The heartbeat starts once the attach is written.
fn attach(transport: &WireTransport) {
    let root = || EnginePath::Host("/".into());
    transport.attach(Attach::new("repl", root()));
}

fn closed(cause: ConnectionClosed) -> Disconnect {
    Disconnect::Lost(ConnectionFailure::Closed(cause))
}

/// The cause recorded by the time the event stream closes.
fn closing_cause(transport: &WireTransport) -> Disconnect {
    assert!(transport.events().recv().is_none());
    transport.disconnect_cause().expect("a recorded cause")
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
        transport.await_attached().unwrap();
        assert_eq!(transport.end().is_ok(), acknowledge);
        peer.join().unwrap();
    }
}

/// A stale control sender neither keeps the line open nor faults.
#[test]
fn a_dropped_transport_records_the_drop_and_leaves_no_owner_of_its_line() {
    let (transport, _peer, _) = probed_every(1, 1_000);
    attach(&transport);
    let sender = transport.control().clone();
    let line = Arc::downgrade(&transport.line);
    let disconnected = transport.endpoint.disconnected.clone();
    drop(transport);
    assert_eq!(
        disconnected.cause(),
        Some(closed(ConnectionClosed::TransportDropped))
    );
    let released = crate::test_helper::eventually(Duration::from_secs(5), || {
        line.upgrade().is_none().then_some(())
    });
    assert!(released.is_some(), "the ticker holds the line past a tick");
    sender.end(crate::process::RootCause::Terminated);
    sender.cancel(DispatchId(1));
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

#[test]
fn a_peer_is_condemned_by_unanswered_probes_not_by_elapsed_time() {
    let (transport, mut peer, probes) = probed_every(2, 20);
    attach(&transport);
    assert_eq!(
        closing_cause(&transport),
        Disconnect::Lost(ConnectionFailure::Silent(Duration::from_millis(20)))
    );
    let mut pings = 0;
    while let Some(frame) = peer.read_frame().unwrap() {
        pings += u32::from(matches!(frame, Frame::Ping(_)));
    }
    assert_eq!(pings, probes);
}

#[test]
fn a_hangup_records_the_disconnect_before_closing_the_event_stream() {
    let (transport, peer) = quiet();
    drop(peer);
    assert_eq!(
        closing_cause(&transport),
        closed(ConnectionClosed::Eof(ProtocolPeer::Engine))
    );
}

/// A failed control write disconnects at once, though the read half stays open.
#[test]
fn a_failed_control_write_marks_the_transport_dead() {
    let (front, _back) = UnixStream::pair().unwrap();
    front.shutdown(std::net::Shutdown::Write).unwrap();
    let transport = WireTransport::adopt(front, Liveness::default()).unwrap();
    transport.control().cancel(DispatchId(1));
    assert!(matches!(
        transport.disconnect_cause(),
        Some(Disconnect::Lost(ConnectionFailure::Closed(
            ConnectionClosed::Io {
                operation: ConnectionOperation::Write,
                ..
            }
        )))
    ));
}

#[test]
fn a_session_frame_reaches_the_installed_sink_with_no_dispatch() {
    struct Forwarding(Mutex<mpsc::Sender<Vec<FOValue>>>);
    impl DeferredSink for Forwarding {
        fn deliver(&self, batch: Vec<FOValue>) {
            self.0.lock().unwrap().send(batch).unwrap();
        }
    }
    let (transport, mut peer) = quiet();
    let (sender, delivered) = mpsc::channel();
    transport.set_deferred_sink(Arc::new(Forwarding(Mutex::new(sender))));
    let batch = vec![FOValue::Int { value: 7 }];
    peer.write_frame(Frame::Session(SessionEvent::DeferredSurface(batch.clone())))
        .unwrap();
    assert_eq!(delivered.recv_timeout(Duration::from_secs(5)), Ok(batch));
}

#[test]
fn a_refusal_from_the_engine_is_the_attach_verdict() {
    let mismatch = ProtocolFailure::VersionMismatch {
        front: PROTOCOL_VERSION + 1,
        engine: PROTOCOL_VERSION,
    };
    let refused =
        WireError::from(Error::new(Reason::Protocol(Box::new(mismatch))).with_hint("ask the host"));
    let (transport, mut peer) = quiet();
    peer.write_frame(Frame::Session(SessionEvent::Refused(refused.clone())))
        .unwrap();
    attach(&transport);
    assert_eq!(
        transport.await_attached(),
        Err(Disconnect::Refused(refused))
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
    let transport = WireTransport::adopt(front, Liveness::default()).unwrap();
    back.write_all(&[1, 0]).unwrap();
    back.shutdown(std::net::Shutdown::Write).unwrap();
    let partial = FrameFailure::Partial {
        part: FramePart::Length,
        got: 2u64.into(),
        expected: 4u64.into(),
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
        transport.probe(&probe),
        Err(ProbeError::Rejected {
            probe: probe.clone(),
            cause
        })
    );
    assert_eq!(peer.join().unwrap(), probe);
}

#[test]
fn a_reader_panic_is_recorded_before_the_event_stream_closes() {
    struct Panicking;
    impl DeferredSink for Panicking {
        fn deliver(&self, _: Vec<FOValue>) {
            panic!("test sink panicked");
        }
    }
    let (transport, mut peer) = quiet();
    transport.set_deferred_sink(Arc::new(Panicking));
    peer.write_frame(Frame::Session(SessionEvent::DeferredSurface(vec![])))
        .unwrap();
    assert_eq!(
        closing_cause(&transport),
        closed(ConnectionClosed::ReaderThreadEnded)
    );
}

#[test]
fn a_dispatch_is_not_sent_once_disconnected_and_in_flight_once_written() {
    let dispatch = |transport: &WireTransport| {
        let run = Run::captured("1", SourceOrigin::named("<test>"));
        crate::carrier::dispatch_to_report(transport, run, &mut (), None)
    };
    let (transport, mut peer) = quiet();
    let cause = closed(ConnectionClosed::TransportDropped);
    transport.disconnect(cause.clone());
    assert_eq!(
        dispatch(&transport),
        Err(DispatchLoss::NotSent(cause.clone()))
    );
    assert_eq!(
        transport.probe(&Probe::Cwd),
        Err(ProbeError::Disconnected(cause))
    );
    assert!(peer.read_frame().unwrap().is_none(), "nothing was written");

    let (transport, mut peer) = quiet();
    let peer = std::thread::spawn(move || {
        let frame = peer.read_frame().unwrap();
        assert!(matches!(frame, Some(Frame::Dispatch { .. })));
    });
    let eof = closed(ConnectionClosed::Eof(ProtocolPeer::Engine));
    assert_eq!(dispatch(&transport), Err(DispatchLoss::InFlight(eof)));
    peer.join().unwrap();
}
