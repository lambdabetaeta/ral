//! One connection, from its `CONNECT` to its close: decode, admit, vet, record, copy.

use std::borrow::Cow;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ral_core::egress::NetPolicy;
use ral_core::sync::LockExt as _;

use crate::connect;
use crate::ledger::{AuditLog, Record};
use crate::pipe::{PipeReader, PipeWriter, ProxyPipe};
use crate::refusal::Refusal;
use crate::vet;

#[derive(Clone)]
pub struct Config {
    pub policy: Arc<NetPolicy>,
    pub audit: AuditLog,
    pub dialer: Arc<dyn vet::Dialer>,
}

const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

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

/// What the judge needs of a client's stream.
pub trait Client: Write + Sized {
    type Reader: Read + Send;
    /// Dropping it must pass end of file to the client.
    type Writer: Write + Send;

    /// Fails with [`io::ErrorKind::TimedOut`] once `deadline` passes, and
    /// bounds no later read.
    fn read_by(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize>;

    /// The two halves, and what aborts both.
    fn split(self) -> io::Result<(Self::Reader, Self::Writer, impl Fn() + Send + Sync)>;
}

impl Client for ProxyPipe {
    type Reader = PipeReader;
    type Writer = PipeWriter;

    fn read_by(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        self.read_deadline(buf, deadline)
    }

    fn split(self) -> io::Result<(PipeReader, PipeWriter, impl Fn() + Send + Sync)> {
        let abort = self.abort_handle();
        let (reader, writer) = self.split();
        Ok((reader, writer, move || abort.abort()))
    }
}

/// A connection's origin, which closing the connection shuts.
#[derive(Default)]
pub struct Origin(Mutex<Upstream>);

#[derive(Default)]
enum Upstream {
    #[default]
    Awaited,
    Held(TcpStream),
    Closed,
}

impl Origin {
    pub fn is_open(&self) -> bool {
        !matches!(*self.0.lock_ignore_poison(), Upstream::Closed)
    }

    /// False, dropping `stream`, once closed.
    pub fn hold(&self, stream: TcpStream) -> bool {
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
            let _ = stream.shutdown(Shutdown::Both);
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
pub fn serve(mut client: impl Client, deadline: Instant, config: &Config, origin: &Origin) {
    let audit = &config.audit;
    let mut buf = [0u8; connect::HEAD_MAX];
    let mut len = 0usize;
    let connect = loop {
        match connect::decode(&buf[..len]) {
            Ok(Some(c)) => break c,
            Ok(None) => {}
            Err(r) => return refuse(&mut client, audit, "", &r),
        }
        if len == buf.len() {
            return refuse(&mut client, audit, "", &HANDSHAKE_TOO_LARGE);
        }
        match client.read_by(&mut buf[len..], deadline) {
            Ok(0) => return refuse(&mut client, audit, "", &HANDSHAKE_EOF),
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return refuse(&mut client, audit, "", &HANDSHAKE_TIMEOUT);
            }
            Err(_) => return,
        }
    };

    let host = connect.host.as_str();
    if !config.policy.admits(&connect.host) {
        let unlisted = Refusal {
            status: 403,
            reason: Cow::Owned(refusal(host)),
        };
        return refuse(&mut client, audit, host, &unlisted);
    }

    let opened = vet::open(&connect.host, &*config.dialer, DIAL_TIMEOUT, || {
        origin.is_open()
    });
    let (upstream, addr) = match opened {
        Ok(opened) => opened,
        Err(r) => return refuse(&mut client, audit, host, &r),
    };
    if !upstream.try_clone().is_ok_and(|watch| origin.hold(watch)) {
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
    if let Some((up, down)) = copy(client, upstream) {
        let _ = record(Some("closed"), Some(up), Some(down));
    }
}

/// Ledger the refusal, then write its status in one piece.
fn refuse(client: &mut impl Write, audit: &AuditLog, host: &str, r: &Refusal) {
    let _ = audit.record(Record::Tunnel {
        host,
        addr: None,
        allowed: false,
        note: Some(&r.reason),
        up: None,
        down: None,
    });
    let head = format!("HTTP/1.1 {} {}\r\n\r\n", r.status, r.reason);
    let _ = client.write_all(head.as_bytes());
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

/// Both directions until each ends, giving the bytes up and down; `None` if
/// the tunnel never started.
fn copy(client: impl Client, upstream: TcpStream) -> Option<(u64, u64)> {
    let (mut reader, writer, abort) = client.split().ok()?;
    let origin_write = upstream.try_clone().ok()?;
    let mut origin_read = upstream;
    let (mut up, mut down) = (0, 0);
    thread::scope(|scope| {
        let (up, down, abort) = (&mut up, &mut down, &abort);
        scope.spawn(move || {
            let mut origin = Counted {
                to: origin_write,
                bytes: 0,
            };
            if io::copy(&mut reader, &mut origin).is_ok() {
                let _ = origin.to.shutdown(Shutdown::Write);
            } else {
                abort();
                let _ = origin.to.shutdown(Shutdown::Both);
            }
            *up = origin.bytes;
        });
        scope.spawn(move || {
            let mut client = Counted {
                to: writer,
                bytes: 0,
            };
            if io::copy(&mut origin_read, &mut client).is_err() {
                abort();
                let _ = origin_read.shutdown(Shutdown::Both);
            }
            *down = client.bytes;
        });
    });
    Some((up, down))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::pipe;
    use std::net::TcpListener;

    #[test]
    fn a_request_unfinished_at_the_deadline_is_refused() {
        let config = Config {
            policy: Arc::new(NetPolicy::offline()),
            audit: AuditLog::in_scratch(),
            dialer: Arc::new(vet::System),
        };
        let (core, pipe) = pipe::new_pipe(Arc::new(|| {}));
        serve(pipe, Instant::now(), &config, &Origin::default());
        let mut head = [0; 12];
        core.pull_for_guest(&mut head);
        assert_eq!(&head, b"HTTP/1.1 408");
        assert!(!core.output_finished(), "the reason follows");
    }

    type Copied = thread::JoinHandle<Option<(u64, u64)>>;

    /// A tunnel over `copy`: the guest's side, the origin's, the proxy's hold
    /// on the origin, and the counts.
    fn tunnel() -> (pipe::CoreSide, TcpStream, TcpStream, Copied) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (origin, _) = listener.accept().unwrap();
        let watch = upstream.try_clone().unwrap();
        let (core, pipe) = pipe::new_pipe(Arc::new(|| {}));
        (
            core,
            origin,
            watch,
            thread::spawn(move || copy(pipe, upstream)),
        )
    }

    /// Passes 1024 bytes each way.
    fn exchange(core: &pipe::CoreSide, origin: &mut TcpStream) {
        assert_eq!(core.push_from_guest(&[1; 1024]), 1024);
        origin.read_exact(&mut [0; 1024]).unwrap();
        origin.write_all(&[2; 1024]).unwrap();
        let mut got = 0;
        while got < 1024 {
            got += core.pull_for_guest(&mut [0; 1024]);
            thread::yield_now();
        }
    }

    #[test]
    fn a_download_the_guest_abandons_keeps_its_count() {
        let (core, mut origin, _watch, copied) = tunnel();
        exchange(&core, &mut origin);
        core.abandon();
        origin.write_all(&[2]).unwrap();
        assert_eq!(copied.join().unwrap(), Some((1024, 1024)));
    }

    #[test]
    fn an_upload_the_origin_refuses_keeps_its_count() {
        let (core, mut origin, watch, copied) = tunnel();
        exchange(&core, &mut origin);
        watch.shutdown(Shutdown::Write).unwrap();
        assert_eq!(core.push_from_guest(&[1]), 1);
        assert_eq!(copied.join().unwrap(), Some((1024, 1024)));
    }
}
