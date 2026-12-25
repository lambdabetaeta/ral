//! One connection, from its `CONNECT` to its close: decode, admit, vet, record, copy.

use std::borrow::Cow;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ral_core::egress::NetPolicy;
use ral_core::protocol::channel::WireStream;
use ral_core::sync::LockExt as _;

use crate::connect;
use crate::ledger::{AuditLog, Record};
use crate::refusal::Refusal;
use crate::vet;

#[derive(Clone)]
pub struct Config {
    pub policy: Arc<NetPolicy>,
    pub audit: AuditLog,
    pub dialer: Arc<dyn vet::Dialer>,
}

const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a refused guest has to end before its stream is closed.
const FAREWELL: Duration = Duration::from_secs(5);

const HANDSHAKE_TOO_LARGE: Refusal = Refusal {
    status: 431,
    reason: Cow::Borrowed("CONNECT head exceeded 8 KiB"),
};
const HANDSHAKE_EOF: Refusal = Refusal {
    status: 400,
    reason: Cow::Borrowed("connection closed before a complete CONNECT head"),
};
const HANDSHAKE_TIMEOUT: Refusal = Refusal {
    status: 408,
    reason: Cow::Borrowed("CONNECT head deadline exceeded"),
};

/// Shut both halves, each by a call of its own: macOS refuses to shut both once one is. Writes
/// go first, so that a thread woken from a read answers nothing.
pub fn close(shutdown: impl Fn(Shutdown) -> io::Result<()>) {
    for half in [Shutdown::Write, Shutdown::Read] {
        let _ = shutdown(half);
    }
}

/// Wake what reads a lost `client`, and leave its end to the last handle's close: on macOS a
/// peer meets the end of a shut write while its own writes still pass. `OpenVMM`'s relay on
/// Windows sees no close alone, and tells no loss from an end.
pub fn lose(client: &WireStream) {
    let _ = client.shutdown(if cfg!(windows) {
        Shutdown::Both
    } else {
        Shutdown::Read
    });
}

/// A connection's origin, which closing the connection shuts.
#[derive(Default)]
pub struct Origin(Mutex<Upstream>);

#[derive(Default)]
enum Upstream {
    #[default]
    Awaited,
    Held(Arc<TcpStream>),
    Closed,
}

impl Origin {
    pub fn is_open(&self) -> bool {
        !matches!(*self.0.lock_ignore_poison(), Upstream::Closed)
    }

    /// False, dropping `stream`, once closed.
    pub fn hold(&self, stream: Arc<TcpStream>) -> bool {
        let mut upstream = self.0.lock_ignore_poison();
        let open = !matches!(*upstream, Upstream::Closed);
        if open {
            *upstream = Upstream::Held(stream);
        }
        open
    }

    pub fn close(&self) {
        let was = std::mem::replace(&mut *self.0.lock_ignore_poison(), Upstream::Closed);
        if let Upstream::Held(stream) = was {
            close(|half| stream.shutdown(half));
        }
    }
}

/// The refusal a `host` outside the allowlist gets.
#[must_use]
pub fn refusal(host: &str) -> String {
    format!(
        "'{host}' is not on the list of sites this assistant is allowed to reach: \
         ask whoever administers this computer to add it if you need this site"
    )
}

/// The record precedes `200`; tunnel bytes remain opaque. A request must be
/// whole by `deadline`.
pub fn serve(mut client: &WireStream, deadline: Instant, config: &Config, origin: &Origin) {
    let audit = &config.audit;
    let mut buf = [0u8; connect::HEAD_MAX];
    let mut len = 0usize;
    let connect = loop {
        match connect::decode(&buf[..len]) {
            Ok(Some(c)) => break c,
            Ok(None) => {}
            Err(r) => return refuse(client, audit, "", &r),
        }
        if len == buf.len() {
            return refuse(client, audit, "", &HANDSHAKE_TOO_LARGE);
        }
        match read_by(client, &mut buf[len..], deadline) {
            Ok(0) => return refuse(client, audit, "", &HANDSHAKE_EOF),
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return refuse(client, audit, "", &HANDSHAKE_TIMEOUT);
            }
            Err(_) => return,
        }
    };
    if client.set_read_timeout(None).is_err() {
        return;
    }

    let host = connect.host.as_str();
    if !config.policy.admits(&connect.host) {
        let unlisted = Refusal {
            status: 403,
            reason: Cow::Owned(refusal(host)),
        };
        return refuse(client, audit, host, &unlisted);
    }

    let opened = vet::open(&connect.host, &*config.dialer, DIAL_TIMEOUT, || {
        origin.is_open()
    });
    let (upstream, addr) = match opened {
        Ok(opened) => opened,
        Err(r) => return refuse(client, audit, host, &r),
    };
    let upstream = Arc::new(upstream);
    if !origin.hold(Arc::clone(&upstream)) {
        return;
    }

    let record = |note, up, down| {
        audit.record(Record::Tunnel {
            host,
            addr: Some(addr),
            allowed: true,
            note,
            up,
            down,
        })
    };
    if record(None, None, None).is_err() {
        return; // an unauditable proxy does not proxy
    }
    if client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .is_err()
    {
        return;
    }
    let (up, down) = copy(client, &upstream);
    let _ = record(Some("closed"), Some(up), Some(down));
}

/// Reads until `deadline`, and then fails with [`io::ErrorKind::TimedOut`].
fn read_by(mut client: &WireStream, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    client.set_read_timeout(Some(left))?;
    // A socket reports an elapsed timeout as `WouldBlock`.
    client.read(buf).map_err(|e| match e.kind() {
        io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
        _ => e,
    })
}

/// Ledger the refusal, write its status in one piece and end. The guest ends
/// next: a close before that would read as a loss.
fn refuse(mut client: &WireStream, audit: &AuditLog, host: &str, r: &Refusal) {
    let _ = audit.record(Record::Tunnel {
        host,
        addr: None,
        allowed: false,
        note: Some(&r.reason),
        up: None,
        down: None,
    });
    let head = format!("HTTP/1.1 {} {}\r\n\r\n", r.status, r.reason);
    if client.write_all(head.as_bytes()).is_ok() && client.shutdown(Shutdown::Write).is_ok() {
        let deadline = Instant::now() + FAREWELL;
        while read_by(client, &mut [0; 4096], deadline).is_ok_and(|n| n > 0) {}
    }
}

/// Counts what `to` accepted, which a failed [`io::copy`] would not say.
struct Counted<W> {
    to: W,
    bytes: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.to.write(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

/// Both directions until each ends, giving the bytes up and down. An end is
/// passed on as an end; a loss is for the close of `client` to tell, which may
/// wait for the guest to read what came before it.
fn copy(client: &WireStream, origin: &TcpStream) -> (u64, u64) {
    let mut to_client = Counted {
        to: client,
        bytes: 0,
    };
    let mut to_origin = Counted {
        to: origin,
        bytes: 0,
    };
    // Whether the upload ended or was lost, once it is over. Locked across its shutdown of the
    // origin, whose socket then no longer tells an end.
    let uploaded = Mutex::new(None);
    let cut = || {
        lose(client);
        close(|half| origin.shutdown(half));
    };
    thread::scope(|scope| {
        let upload = thread::Builder::new().spawn_scoped(scope, || {
            let ended = io::copy(&mut &*client, &mut to_origin).is_ok();
            let mut uploaded = uploaded.lock_ignore_poison();
            *uploaded = Some(ended);
            if ended {
                let _ = origin.shutdown(Shutdown::Write);
            } else {
                cut();
            }
            drop(uploaded);
        });
        // A reset fails one call alone, perhaps the upload's; the next read finds an
        // end, but a socket with no peer.
        let ended = upload.is_ok() && io::copy(&mut &*origin, &mut to_client).is_ok() && {
            let uploaded = uploaded.lock_ignore_poison();
            uploaded.unwrap_or_else(|| origin.peer_addr().is_ok())
        };
        if ended {
            let _ = client.shutdown(Shutdown::Write);
        } else {
            cut();
        }
    });
    (to_origin.bytes, to_client.bytes)
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_request_unfinished_at_the_deadline_is_refused() {
        let config = Config {
            policy: Arc::new(NetPolicy::offline()),
            audit: AuditLog::in_scratch(),
            dialer: Arc::new(vet::System),
        };
        for patience in [Duration::ZERO, Duration::from_millis(20)] {
            let (mut guest, host) = UnixStream::pair().unwrap();
            let deadline = Instant::now() + patience;
            let config = config.clone();
            let served =
                thread::spawn(move || serve(&host.into(), deadline, &config, &Origin::default()));
            let mut said = String::new();
            guest.read_to_string(&mut said).unwrap();
            assert!(said.starts_with("HTTP/1.1 408 "), "{said}");
            drop(guest);
            served.join().unwrap();
        }
    }

    type Copied = thread::JoinHandle<((u64, u64), WireStream)>;

    /// A tunnel over `copy`: the guest's side, the origin's, the proxy's hold
    /// on the origin, and the counts with the client.
    fn tunnel() -> (UnixStream, TcpStream, TcpStream, Copied) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (origin, _) = listener.accept().unwrap();
        let watch = upstream.try_clone().unwrap();
        let (guest, client) = UnixStream::pair().unwrap();
        let copied = thread::spawn(move || {
            let client = client.into();
            (copy(&client, &upstream), client)
        });
        (guest, origin, watch, copied)
    }

    /// Passes 1024 bytes each way.
    fn exchange(guest: &mut UnixStream, origin: &mut TcpStream) {
        guest.write_all(&[1; 1024]).unwrap();
        origin.read_exact(&mut [0; 1024]).unwrap();
        origin.write_all(&[2; 1024]).unwrap();
        guest.read_exact(&mut [0; 1024]).unwrap();
    }

    /// A guest tells a loss from an end by a send, once it has read the end. So it must read none
    /// before the close, which refuses the send on every system.
    fn assert_lost(mut guest: &UnixStream, client: WireStream) {
        guest.set_nonblocking(true).unwrap();
        let early = guest.read(&mut [0]).map_err(|e| e.kind());
        assert_eq!(early, Err(io::ErrorKind::WouldBlock));
        drop(client);
        match guest.read(&mut [0]) {
            Ok(n) => assert!(n == 0 && guest.write(&[0]).is_err()),
            Err(e) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
        }
    }

    #[test]
    fn a_download_the_guest_abandons_keeps_its_count() {
        let (mut guest, mut origin, _watch, copied) = tunnel();
        exchange(&mut guest, &mut origin);
        drop(guest);
        origin.write_all(&[2]).unwrap();
        assert_eq!(copied.join().unwrap().0, (1024, 1024));
    }

    #[test]
    fn an_upload_the_origin_refuses_keeps_its_count_and_is_a_loss() {
        let (mut guest, mut origin, watch, copied) = tunnel();
        exchange(&mut guest, &mut origin);
        watch.shutdown(Shutdown::Write).unwrap();
        guest.write_all(&[1]).unwrap();
        let (bytes, client) = copied.join().unwrap();
        assert_eq!(bytes, (1024, 1024));
        assert_lost(&guest, client);
    }

    #[test]
    fn an_origins_end_is_an_end_and_its_reset_a_loss() {
        let (mut guest, origin, _watch, _copied) = tunnel();
        origin.shutdown(Shutdown::Write).unwrap();
        assert_eq!(guest.read(&mut [0]).unwrap(), 0);
        guest.write_all(&[0]).unwrap();

        let (mut guest, mut origin, _watch, copied) = tunnel();
        exchange(&mut guest, &mut origin);
        guest.write_all(b"unread, so the close is a reset").unwrap();
        origin.peek(&mut [0]).unwrap();
        drop(origin);
        assert_lost(&guest, copied.join().unwrap().1);
    }

    /// Whichever direction learns of the reset, the guest reads no end.
    #[test]
    fn a_reset_that_the_upload_meets_is_a_loss() {
        for _ in 0..200 {
            let (guest, origin, _watch, copied) = tunnel();
            let mut sending = guest.try_clone().unwrap();
            let upload = thread::spawn(move || while sending.write_all(&[1; 512]).is_ok() {});
            origin.peek(&mut [0]).unwrap();
            drop(origin);
            // Bytes that the host never read make its close a reset here.
            assert_lost(&guest, copied.join().unwrap().1);
            upload.join().unwrap();
        }
    }
}
