//! Transport write deadlines.

#![cfg(unix)]

use ral_core::carrier::{DispatchLoss, SocketTransport, Transport, WaitError};
use ral_core::process::{CancelCause, SessionScope};
use ral_core::protocol::channel::Liveness;
use ral_core::protocol::{DispatchId, Frame, Run};
use ral_core::source::SourceOrigin;
use ral_core::test_access::{channel_from_stream, read_frame, write_frame};
use ral_core::test_helper::eventually;
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Far beyond the write deadline, and below what a hang would take.
const BOUND: Duration = Duration::from_secs(5);

/// Whether `peer` has bytes to read, which stay unread.
fn has_inbound_bytes(peer: &UnixStream) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = [PollFd::new(peer, PollFlags::IN)];
    poll(&mut fds, Some(&Timespec::default())).expect("poll") > 0
}

/// A peer that never reads stalls a dispatch larger than the socket's buffer, and nobody but the
/// writer waits for it. The write deadline disconnects the transport though the peer keeps
/// sending, and the partial frame is the last the peer sees.
#[test]
fn a_stalled_write_disconnects_the_transport() {
    let (host, peer) = UnixStream::pair().expect("socketpair");
    let liveness = Liveness {
        interval: Duration::from_millis(10),
        deadline: Duration::from_secs(1),
        patience: BOUND,
    };
    let transport = SocketTransport::adopt(host, liveness).expect("adopt");

    let mut talker = channel_from_stream(peer.try_clone().expect("clone"));
    std::thread::spawn(move || {
        for seq in 1.. {
            if write_frame(&mut talker, Frame::Pong(seq)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let within = SessionScope::default().child();
    let lost = std::thread::scope(|threads| {
        let dispatcher = threads.spawn(|| {
            let run = Run::captured("x".repeat(1024 * 1024), SourceOrigin::named("<test>"));
            transport.dispatch(DispatchId(1), run, &mut (), &within)
        });
        assert!(eventually(BOUND, || has_inbound_bytes(&peer).then_some(())).is_some());
        within.cancel(CancelCause::Cancelled);
        assert_eq!(transport.disconnect_cause(), None, "the cancel waited");
        dispatcher.join().unwrap()
    });
    assert!(
        matches!(
            &lost,
            Err(DispatchLoss::InFlight(WaitError::Disconnected(_)))
        ),
        "{lost:?}"
    );

    let mut peer = channel_from_stream(peer);
    assert!(
        !matches!(read_frame(&mut peer), Ok(Some(_))),
        "a whole frame followed"
    );
}
