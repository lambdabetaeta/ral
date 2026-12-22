//! Transport write deadlines and dispatch interruption.

#![cfg(unix)]

use ral_core::HostSurface;
use ral_core::carrier::{IdentityTransport, Transport, WireTransport, dispatch_to_report};
use ral_core::data::datum::Datum as _;
use ral_core::engine::EngineDefinition;
use ral_core::fact::ExitCode as _;
use ral_core::io::terminal::TerminalState;
use ral_core::path::EnginePath;
use ral_core::protocol::channel::Liveness;
use ral_core::protocol::{Attach, DispatchId, Frame, Ran, Report, Run};
use ral_core::shell::runtime::{CapturePolicy, Observation, Observed};
use ral_core::source::SourceOrigin;
use ral_core::test_access::{wire_from_stream, wire_read_frame, wire_write_frame};
use ral_core::test_helper::eventually;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Far beyond the write deadline, and below what a hang would take.
const BOUND: Duration = Duration::from_secs(5);

/// Whether `peer` has bytes to read, which stay unread.
fn has_inbound_bytes(peer: &UnixStream) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = [PollFd::new(peer, PollFlags::IN)];
    poll(&mut fds, Some(&Timespec::default())).expect("poll") > 0
}

/// A peer that never reads stalls a dispatch larger than the socket's buffer.
/// The write deadline disconnects the transport though the peer keeps sending,
/// which releases a cancel queued behind the write and the event stream, and
/// the partial frame is the last the peer sees.
#[test]
fn a_stalled_write_disconnects_the_transport() {
    let (host, peer) = UnixStream::pair().expect("socketpair");
    let liveness = Liveness {
        interval: Duration::from_millis(10),
        deadline: Duration::from_millis(100),
    };
    let transport = Arc::new(WireTransport::adopt(host, liveness).expect("adopt"));

    let mut talker = wire_from_stream(peer.try_clone().expect("clone"));
    std::thread::spawn(move || {
        for seq in 1.. {
            if wire_write_frame(&mut talker, Frame::Pong(seq)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let dispatcher = transport.clone();
    std::thread::spawn(move || {
        let run = Run::captured("x".repeat(1024 * 1024), SourceOrigin::named("<test>"));
        let _ = dispatcher.dispatch(DispatchId(1), run, &mut (), None);
    });
    // The first bytes arrive once the dispatch holds the write lock.
    assert!(eventually(BOUND, || has_inbound_bytes(&peer).then_some(())).is_some());

    let started = Instant::now();
    transport.control().cancel(DispatchId(1));
    assert!(
        transport.disconnect_cause().is_some(),
        "the cancel waited for the deadline"
    );
    assert!(transport.events().recv().is_none());
    assert!(started.elapsed() < BOUND, "took {:?}", started.elapsed());

    let mut peer = wire_from_stream(peer);
    assert!(
        !matches!(wire_read_frame(&mut peer), Ok(Some(_))),
        "a whole frame followed"
    );
}

static BARE: [EngineDefinition; 1] = [EngineDefinition {
    tag: "bare",
    runtime: |_| HostSurface::default().runtime(TerminalState::default()),
    boot: |_, _| Ok(None),
    resolve_profile: |_, _| {
        Err(ral_core::error::Error::new(ral_core::fact::Reason::State(
            Box::new(ral_core::fact::StateFailure::NoChildEngines),
        )))
    },
}];

#[test]
fn an_interrupt_through_the_control_sender_stops_an_in_flight_run() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let root = EnginePath::Host(dir.path().into());
    let transport = IdentityTransport::boot(&BARE, Attach::new("bare", root.clone(), root))
        .expect("a bare engine boots");

    // The child marks itself started: an interrupt before dispatch is dropped.
    let marker = dir.path().join("started");
    let source = format!(
        "/bin/sh -c ': >\"$0\"; exec /bin/sleep 30' '{}'",
        marker.display()
    );
    let sender = transport.control().clone();
    std::thread::spawn(move || {
        eventually(BOUND, || marker.exists().then_some(())).expect("the child starts");
        sender.interrupt();
    });

    let started = Instant::now();
    let run = Run {
        trail: Some(CapturePolicy::Off),
        ..Run::captured(source, SourceOrigin::named("<test>"))
    };
    let report = dispatch_to_report(&transport, run, &mut (), None).expect("a report");
    assert!(
        started.elapsed() < 2 * BOUND,
        "slept {:?} of its 30 s",
        started.elapsed()
    );
    let Report::Ran(Ran { ending, trail, .. }) = report else {
        panic!("the run must reach evaluation, got {report:?}");
    };
    assert_eq!(ending.code(), 130, "the child is torn down with SIGINT");
    let struck = trail.iter().any(|fact| {
        matches!(
            Observation::decode(fact).expect("an observation").what,
            Observed::Command(c) if c.argv.iter().any(|a| a.contains("sleep"))
        )
    });
    assert!(struck, "the report carries the struck command: {trail:?}");
}
