//! One connection, from its `CONNECT` to its close: decode, admit, vet, record, copy.

use std::borrow::Cow;
use std::io::{self, Read as _};
use std::sync::Arc;
use std::time::Duration;

use guest_abi::egress::NetPolicy;
use guest_abi::tunnel::{Inbound, Outbound, carry};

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

/// How long a refused guest has to end, and then to say its last word.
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

/// The refusal a `host` outside the allowlist gets.
#[must_use]
pub fn refusal(host: &str) -> String {
    format!(
        "'{host}' is not on the list of sites this assistant is allowed to reach: \
         ask whoever administers this computer to add it if you need this site"
    )
}

/// The record precedes `200`; tunnel bytes remain opaque. A request must be
/// whole within the limit that `inbound` came with.
pub fn serve(mut inbound: Inbound, mut outbound: Outbound, config: &Config) {
    let audit = &config.audit;
    let mut buf = [0u8; connect::HEAD_MAX];
    let mut len = 0usize;
    let connect = loop {
        match connect::decode(&buf[..len]) {
            Ok(Some(c)) => break c,
            Ok(None) => {}
            Err(r) => return refuse(inbound, outbound, audit, "", &r),
        }
        if len == buf.len() {
            return refuse(inbound, outbound, audit, "", &HANDSHAKE_TOO_LARGE);
        }
        match inbound.read(&mut buf[len..]) {
            Ok(0) => return refuse(inbound, outbound, audit, "", &HANDSHAKE_EOF),
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return refuse(inbound, outbound, audit, "", &HANDSHAKE_TIMEOUT);
            }
            Err(_) => return,
        }
    };
    inbound.limit(None);

    let host = connect.host.as_str();
    if !config.policy.admits(&connect.host) {
        let unlisted = Refusal {
            status: 403,
            reason: Cow::Owned(refusal(host)),
        };
        return refuse(inbound, outbound, audit, host, &unlisted);
    }

    let opened = vet::open(&connect.host, &*config.dialer, DIAL_TIMEOUT, || {
        !inbound.is_stopped()
    });
    let (upstream, addr) = match opened {
        Ok(opened) => opened,
        Err(r) => return refuse(inbound, outbound, audit, host, &r),
    };
    if inbound.is_stopped() {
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
    if outbound
        .send(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .is_err()
    {
        return;
    }
    let (up, down) = carry(inbound, outbound, upstream, None);
    let _ = record(Some("closed"), Some(up), Some(down));
}

/// Ledger the refusal, answer with its status and end. The guest ends next: the
/// last word before that would read as a loss.
fn refuse(mut inbound: Inbound, mut outbound: Outbound, audit: &AuditLog, host: &str, r: &Refusal) {
    let _ = audit.record(Record::Tunnel {
        host,
        addr: None,
        allowed: false,
        note: Some(&r.reason),
        up: None,
        down: None,
    });
    let head = format!("HTTP/1.1 {} {}\r\n\r\n", r.status, r.reason);
    let buf = &mut [0; 4096];
    inbound.limit(Some(FAREWELL));
    if outbound.send(head.as_bytes()).is_ok() && outbound.end().is_ok() {
        while inbound.read(buf).is_ok_and(|n| n > 0) {}
    }
    inbound.limit(Some(FAREWELL));
    drop(outbound);
    while inbound.read(buf).is_ok() {}
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use guest_abi::egress::Host;
    use guest_abi::tunnel::split;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::os::unix::net::UnixStream;
    use std::thread;

    const LIMIT: Duration = Duration::from_millis(200);

    /// Answers later than a request may take.
    struct SlowDialer(TcpListener);

    impl vet::Dialer for SlowDialer {
        fn resolve(&self, _: &Host) -> io::Result<Vec<SocketAddr>> {
            Ok(vec!["93.184.216.34:443".parse().unwrap()])
        }

        fn dial(&self, _: SocketAddr, _: Duration) -> io::Result<TcpStream> {
            thread::sleep(2 * LIMIT);
            TcpStream::connect(self.0.local_addr()?)
        }
    }

    #[test]
    fn the_limit_on_a_request_is_none_on_the_dial() {
        let config = Config {
            policy: Arc::new(NetPolicy::for_test(&["a.example"])),
            audit: AuditLog::in_scratch(),
            dialer: Arc::new(SlowDialer(TcpListener::bind("127.0.0.1:0").unwrap())),
        };
        let (guest, host) = UnixStream::pair().unwrap();
        let (mut said_by_gate, mut said) = split(guest, Arc::default()).unwrap();
        said.send(b"CONNECT a.example:443 HTTP/1.1\r\nHost: a.example:443\r\n\r\n")
            .unwrap();
        let served = thread::spawn(move || {
            let (inbound, outbound) = split(host, Arc::default()).unwrap();
            inbound.limit(Some(LIMIT));
            serve(inbound, outbound, &config);
        });
        let mut head = [0; 12];
        said_by_gate.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"HTTP/1.1 200");
        drop(said);
        served.join().unwrap();
    }

    #[test]
    fn a_request_unfinished_at_the_deadline_is_refused() {
        let config = Config {
            policy: Arc::new(NetPolicy::offline()),
            audit: AuditLog::in_scratch(),
            dialer: Arc::new(vet::System),
        };
        for patience in [Duration::ZERO, Duration::from_millis(20)] {
            let (guest, host) = UnixStream::pair().unwrap();
            let (mut said_by_gate, said) = split(guest, Arc::default()).unwrap();
            let config = config.clone();
            let served = thread::spawn(move || {
                let (inbound, outbound) = split(host, Arc::default()).unwrap();
                inbound.limit(Some(patience));
                serve(inbound, outbound, &config);
            });
            let mut head = String::new();
            said_by_gate.read_to_string(&mut head).unwrap();
            assert!(head.starts_with("HTTP/1.1 408 "), "{head}");
            drop(said);
            served.join().unwrap();
        }
    }
}
