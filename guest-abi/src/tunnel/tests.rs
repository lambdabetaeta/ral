use super::*;
use crate::relay::{deaf_pair, pair};
use std::thread::JoinHandle;
use std::time::Instant;

const MIB: usize = 1 << 20;
/// Long past every bound of a tunnel's.
const WAIT: Duration = Duration::from_secs(60);

type Side = JoinHandle<(u64, u64)>;

/// One side of a tunnel, and the application's end of its socket.
fn side(carrier: TcpStream, farewell: Option<Duration>) -> (TcpStream, Side) {
    let (application, local) = pair().unwrap();
    application.set_read_timeout(Some(WAIT)).unwrap();
    application.set_write_timeout(Some(WAIT)).unwrap();
    let (inbound, outbound) = split(carrier, Arc::default()).unwrap();
    let carried = thread::spawn(move || carry(inbound, outbound, local, farewell));
    (application, carried)
}

/// A program and an origin, joined by two sides over a carrier that tells of no end.
fn tunnel() -> ((TcpStream, Side), (TcpStream, Side)) {
    let (guest, host) = deaf_pair().unwrap();
    (side(guest, None), side(host, None))
}

fn over<T>(thread: JoinHandle<T>) -> T {
    let deadline = Instant::now() + WAIT;
    while !thread.is_finished() {
        assert!(Instant::now() < deadline, "it never ends");
        thread::sleep(Duration::from_millis(1));
    }
    thread.join().unwrap()
}

fn reset(socket: TcpStream) {
    set_socket_linger(&socket, Some(Duration::ZERO)).unwrap();
    drop(socket);
}

/// Reads to the end, or to the loss.
fn rest(mut from: &TcpStream) -> (Vec<u8>, io::Result<()>) {
    let mut bytes = Vec::new();
    let read = from.read_to_end(&mut bytes);
    (bytes, read.map(drop))
}

fn is_reset(end: &io::Result<()>) -> bool {
    end.as_ref().is_err_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
        )
    })
}

fn assert_reset(from: &TcpStream) {
    let (_, end) = rest(from);
    assert!(is_reset(&end), "a loss must not read as an end: {end:?}");
}

/// The program sends `sent` and ends; the origin echoes it and ends.
fn echoed(sent: &[u8]) {
    let ((program, guest), (origin, host)) = tunnel();
    let echo = thread::spawn(move || {
        io::copy(&mut &origin, &mut &origin).unwrap();
        origin.shutdown(Shutdown::Write).unwrap();
        origin
    });
    thread::scope(|scope| {
        scope.spawn(|| {
            (&program).write_all(sent).unwrap();
            program.shutdown(Shutdown::Write).unwrap();
        });
        let (got, end) = rest(&program);
        end.unwrap();
        assert!(got == sent, "{} of {} came back", got.len(), sent.len());
    });
    drop(over(echo));
    let count = sent.len() as u64;
    assert_eq!(over(guest), (count, count));
    assert_eq!(over(host), (count, count));
}

#[test]
fn both_ends_arrive_over_a_carrier_that_tells_of_none() {
    for size in [0, 16, MIB] {
        echoed(&vec![7; size]);
    }
}

/// Eight descriptors each, and macOS gives a process 256.
#[test]
fn many_tunnels_at_once_all_end() {
    thread::scope(|scope| {
        for n in 0..16 {
            scope.spawn(move || {
                let sent: Vec<u8> = (0..=250).cycle().skip(n).take(MIB).collect();
                echoed(&sent);
            });
        }
    });
}

#[test]
fn a_side_that_has_ended_still_receives() {
    let ((mut program, guest), (origin, host)) = tunnel();
    origin.shutdown(Shutdown::Write).unwrap();
    assert_eq!(program.read(&mut [0]).unwrap(), 0);
    program.write_all(&vec![7; MIB]).unwrap();
    drop(program);
    let (got, end) = rest(&origin);
    end.unwrap();
    assert_eq!(got.len(), MIB);
    over(guest);
    over(host);
}

/// The program leaves the origin blocked in its write, before its own end and after it.
#[test]
fn a_reader_that_leaves_early_frees_a_blocked_writer() {
    for ended in [false, true] {
        let ((mut program, guest), (mut origin, host)) = tunnel();
        if ended {
            program.shutdown(Shutdown::Write).unwrap();
        }
        let flood = thread::spawn(move || while origin.write_all(&[7; 4096]).is_ok() {});
        program.read_exact(&mut [0; 4096]).unwrap();
        reset(program);
        over(guest);
        over(host);
        over(flood);
    }
}

#[test]
fn a_break_in_mid_body_is_no_end() {
    for by_program in [false, true] {
        for ended in [false, true] {
            let (program, origin) = tunnel();
            let ((mut breaks, one), (mut reads, other)) = if by_program {
                (program, origin)
            } else {
                (origin, program)
            };
            if ended {
                reads.shutdown(Shutdown::Write).unwrap();
            }
            breaks.write_all(&[7; 1000]).unwrap();
            reads.read_exact(&mut [0; 1000]).unwrap();
            reset(breaks);
            assert_reset(&reads);
            over(one);
            over(other);
        }
    }
}

/// The last word waits for as long as the program takes nothing, and then arrives.
#[test]
fn a_loss_reaches_a_program_that_stopped_reading_for_a_while() {
    let ((mut program, guest), (mut origin, host)) = tunnel();
    let pause = Duration::from_secs(1);
    origin.set_write_timeout(Some(pause)).unwrap();
    while origin.write_all(&[7; 4096]).is_ok() {}
    reset(origin);
    program.write_all(&[7; 1000]).unwrap();
    program.shutdown(Shutdown::Write).unwrap();
    thread::sleep(GRACE + pause);
    let (got, end) = rest(&program);
    // Guest finished: its reset was sent, and TCP did not deliver it.
    assert!(
        is_reset(&end),
        "{end:?} after {} bytes; sides finished: guest {}, host {}",
        got.len(),
        guest.is_finished(),
        host.is_finished()
    );
    over(guest);
    over(host);
}

/// Whichever thread learns of the reset, it is told as one.
#[test]
fn a_reset_that_the_upload_meets_is_no_end() {
    for _ in 0..100 {
        let ((program, guest), (origin, host)) = tunnel();
        let sending = program.try_clone().unwrap();
        let upload = thread::spawn(move || {
            loop {
                (&sending).write_all(&[1; 512])?;
            }
        });
        origin.peek(&mut [0]).unwrap();
        reset(origin);
        // Linux tells the program's two threads of it once, whichever asks first.
        let (_, read) = rest(&program);
        let written = over(upload);
        assert!(
            is_reset(&read) || is_reset(&written),
            "{read:?}, {written:?}"
        );
        over(guest);
        over(host);
    }
}

/// Linux gives a reset's error to one call, and to later reads an end.
#[test]
fn a_reset_that_the_download_met_is_no_end_to_the_upload() {
    let (application, local) = pair().unwrap();
    let (peer, carrier) = pair().unwrap();
    let (mut inbound, _) = split(peer, Arc::default()).unwrap();
    let (_, mut outbound) = split(carrier, Arc::default()).unwrap();
    let local = Socket::new(local, Arc::default()).unwrap();
    reset(application);
    while (&local).write(&[0]).is_ok() {}
    let (_, whole) = channel();
    assert_eq!(upload(&mut outbound, &local, &whole), 0);
    drop(outbound);
    let said = inbound.read(&mut [0]).unwrap_err();
    assert_eq!(said.kind(), ConnectionReset, "Gone, and no End before it");
}

#[test]
fn a_carrier_that_breaks_is_a_loss() {
    // Within a length, within the bytes, between two frames, and once the last word is said.
    let breaks: [&[u8]; 4] = [&[3], &[3, 0, 7], &[1, 0, 7], &[1, 0, 7, 0xff, 0xff]];
    for said in breaks {
        let (mut peer, carrier) = pair().unwrap();
        let (application, carried) = side(carrier, None);
        peer.write_all(said).unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        assert_reset(&application);
        over(carried);
    }
}

#[test]
fn frames_that_came_together_cost_no_further_poll() {
    let (mut peer, carrier) = pair().unwrap();
    peer.write_all(&[0; 2000]).unwrap();
    while carrier.peek(&mut [0; 2000]).unwrap() < 2000 {}
    let (mut inbound, _outbound) = split(carrier, Arc::default()).unwrap();
    assert_eq!(inbound.read(&mut [0]).unwrap(), 0);
    // Any poll fails from here on.
    inbound.limit(Some(Duration::ZERO));
    for _ in 1..1000 {
        assert_eq!(inbound.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn nothing_follows_a_frame_that_failed() {
    let (peer, carrier) = pair().unwrap();
    let (inbound, mut outbound) = split(carrier, Arc::default()).unwrap();
    inbound.limit(Some(Duration::from_millis(100)));
    while outbound.send(&[7; DATA]).is_ok() {}
    // There is time and, as the peer reads, room for a last word.
    inbound.limit(None);
    let reading = thread::spawn(move || rest(&peer).0);
    drop(outbound);
    let said = over(reading);
    assert!(!said.ends_with(&GONE.to_le_bytes()));
}

/// The peer reads nothing, or says nothing: what is lost is let go all the same.
#[test]
fn a_silent_peer_holds_no_lost_tunnel() {
    let (_peer, carrier) = pair().unwrap();
    let (application, carried) = side(carrier, None);
    reset(application);
    over(carried);

    let (mut peer, carrier) = pair().unwrap();
    let (mut application, carried) = side(carrier, None);
    let flood = thread::spawn(move || while application.write_all(&[7; 4096]).is_ok() {});
    peer.read_exact(&mut [0; 4096]).unwrap();
    peer.write_all(&GONE.to_le_bytes()).unwrap();
    over(carried);
    over(flood);
}

/// The other direction is lost while this one waits for an application that reads nothing.
#[test]
fn an_application_that_reads_nothing_holds_no_lost_tunnel() {
    let (peer, carrier) = pair().unwrap();
    let (mut application, carried) = side(carrier, None);
    let frame = [&1000_u16.to_le_bytes()[..], &[7; 1000]].concat();
    // Until the carrier, too, is full.
    peer.set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    while (&peer).write_all(&frame).is_ok() {}
    drop(peer);
    // The upload learns of the loss by writing, while the download waits on the application.
    let written = loop {
        if let Err(e) = application.write_all(&[7]) {
            break Err(e);
        }
        if carried.is_finished() {
            break Ok(());
        }
        thread::sleep(Duration::from_millis(1));
    };
    over(carried);
    let (_, read) = rest(&application);
    assert!(
        is_reset(&read) || is_reset(&written),
        "{read:?}, {written:?}"
    );
}

#[test]
fn a_program_silent_after_the_other_end_is_given_up_and_not_before() {
    let farewell = Duration::from_millis(50);
    let (peer, carrier) = pair().unwrap();
    let (mut program, carried) = side(carrier, Some(farewell));
    let (mut inbound, mut outbound) = split(peer, Arc::default()).unwrap();
    thread::sleep(4 * farewell);
    program.write_all(b"late").unwrap();
    inbound.read_exact(&mut [0; 4]).unwrap();
    outbound.send(b"refused").unwrap();
    outbound.end().unwrap();
    let (got, end) = rest(&program);
    end.unwrap();
    assert_eq!(got, b"refused");
    assert!(inbound.read(&mut [0]).is_err(), "given up, not ended");
    drop(outbound);
    over(carried);
}
