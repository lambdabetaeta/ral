#![allow(clippy::disallowed_methods, reason = "test code")]

//! The gate end to end, each tunnel a plain socket pair.
//! Resolution is vetted normally; injected dials reach only local fixtures.
//! Tests are serial because thread counts are process-wide.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use guest_abi::ports::TUNNELS;
use netgate::{AuditLog, Config, Dialer, Gate, LEDGER, refusal};
use ral_core::egress::{Host, NetPolicy};
use ral_core::own::{OwnDir, TestDir};

/// Must match the private `gate::CAP`.
const CAP: usize = 2 * TUNNELS;
const WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Resolve,
    Dial,
}

struct Hold {
    at: Step,
    reached: Sender<()>,
    resume: Mutex<Receiver<()>>,
}

struct TestDialer {
    fixture: SocketAddr,
    resolve_to: Option<SocketAddr>,
    hold: Option<Hold>,
    panic_on_resolve: bool,
    resolves: AtomicUsize,
    dials: AtomicUsize,
}

/// The default fixture has no listener, so an unexpected dial fails loudly.
impl Default for TestDialer {
    fn default() -> Self {
        Self::to("127.0.0.1:1".parse().unwrap())
    }
}

impl TestDialer {
    fn to(fixture: SocketAddr) -> Self {
        Self {
            fixture,
            resolve_to: Some("93.184.216.34:443".parse().unwrap()),
            hold: None,
            panic_on_resolve: false,
            resolves: AtomicUsize::new(0),
            dials: AtomicUsize::new(0),
        }
    }

    fn wait_if_held(&self, step: Step) {
        if let Some(hold) = self.hold.as_ref().filter(|hold| hold.at == step) {
            hold.reached.send(()).unwrap();
            hold.resume.lock().unwrap().recv().unwrap();
        }
    }
}

impl Dialer for TestDialer {
    fn resolve(&self, _host: &Host) -> std::io::Result<Vec<SocketAddr>> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        assert!(!self.panic_on_resolve, "injected");
        self.wait_if_held(Step::Resolve);
        Ok(self.resolve_to.into_iter().collect())
    }

    fn dial(&self, _addr: SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
        self.dials.fetch_add(1, Ordering::SeqCst);
        self.wait_if_held(Step::Dial);
        TcpStream::connect_timeout(&self.fixture, timeout)
    }
}

/// Serves each connection by echoing it, and ends once it has.
fn spawn_echo_fixture() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                std::io::copy(&mut &stream, &mut &stream)
                    .and_then(|_| stream.shutdown(Shutdown::Write))
            });
        }
    });
    addr
}

fn spawn_flood_fixture() -> (SocketAddr, Receiver<()>, Receiver<std::io::Result<()>>) {
    let (ready_tx, ready_rx) = channel();
    let (addr, done) = spawn_bounded_fixture(move |mut stream| {
        let chunk = [0u8; 8192];
        for _ in 0..32 {
            stream.write_all(&chunk)?;
        }
        let _ = ready_tx.send(());
        loop {
            if let Err(e) = stream.write_all(&chunk) {
                return if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    Err(e)
                } else {
                    Ok(())
                };
            }
        }
    });
    (addr, ready_rx, done)
}

fn spawn_bounded_fixture<T: Send + 'static>(
    serve: impl FnOnce(TcpStream) -> std::io::Result<T> + Send + 'static,
) -> (SocketAddr, Receiver<std::io::Result<T>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    thread::spawn(move || {
        let served = listener.accept().and_then(|(stream, _)| {
            stream.set_read_timeout(Some(WAIT))?;
            stream.set_write_timeout(Some(WAIT))?;
            serve(stream)
        });
        tx.send(served)
    });
    (addr, rx)
}

fn connect_request(host: &str) -> Vec<u8> {
    format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nUser-Agent: test\r\n\r\n")
        .into_bytes()
}

/// A gate, stopped and joined when dropped.
struct Machine {
    gate: Gate,
    state: TestDir,
    dialer: Arc<TestDialer>,
}

fn machine(dialer: TestDialer) -> Machine {
    let state = OwnDir::for_test("netgate").unwrap();
    let audit = AuditLog::for_test(&state);
    machine_with(dialer, state, audit)
}

fn machine_with(dialer: TestDialer, state: TestDir, audit: AuditLog) -> Machine {
    let dialer = Arc::new(dialer);
    let gate = Gate::new(Config {
        policy: Arc::new(NetPolicy::for_test(&["a.example"])),
        audit,
        dialer: dialer.clone(),
    });
    Machine {
        gate,
        state,
        dialer,
    }
}

impl Machine {
    /// The guest's end of a fresh stream to the gate.
    fn connect(&self) -> UnixStream {
        let (guest, host) = UnixStream::pair().unwrap();
        guest.set_read_timeout(Some(WAIT)).unwrap();
        guest.set_write_timeout(Some(WAIT)).unwrap();
        self.gate.admit(host.into());
        guest
    }

    fn tunnel(&self) -> UnixStream {
        let mut guest = self.connect();
        guest.write_all(&connect_request("a.example")).unwrap();
        let head = answer(&mut guest);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        guest
    }

    fn calls(&self) -> (usize, usize) {
        let count = |calls: &AtomicUsize| calls.load(Ordering::SeqCst);
        (count(&self.dialer.resolves), count(&self.dialer.dials))
    }

    /// Stop the gate and join it, within `WAIT`.
    fn stop(&self) -> Result<(), String> {
        self.gate.stop();
        let gate = self.gate.clone();
        let (tx, rx) = channel();
        thread::spawn(move || tx.send(gate.join()));
        rx.recv_timeout(WAIT)
            .expect("a stopped gate must end promptly")
    }

    /// The ledger, once the gate has stopped.
    fn ledger(&self) -> Vec<serde_json::Value> {
        assert_eq!(self.stop(), Ok(()));
        let text = String::from_utf8(self.state.read(LEDGER).unwrap()).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let ended = self.stop();
        assert!(thread::panicking() || ended.is_ok() || self.dialer.panic_on_resolve);
    }
}

/// The response head, read to its last byte and no further.
fn answer(guest: &mut UnixStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        guest.read_exact(&mut byte).unwrap();
        head.extend(byte);
    }
    String::from_utf8(head).unwrap()
}

/// Whether the gate has closed `guest` whole, and not only ended its own half.
fn closed(guest: &UnixStream) -> bool {
    (&*guest).write_all(&[0]).is_err()
}

#[test]
#[serial_test::serial]
fn origin_fin_preserves_the_guest_upload_until_its_own_fin() {
    const RESPONSE: &[u8] = b"origin is done sending";
    const PREFIX: &[u8] = b"upload before origin FIN; ";
    const SUFFIX: &[u8] = b"upload after origin FIN";
    let (fixture, received) = spawn_bounded_fixture(|mut stream| {
        let mut prefix = vec![0; PREFIX.len()];
        stream.read_exact(&mut prefix)?;
        stream.write_all(RESPONSE)?;
        stream.shutdown(Shutdown::Write)?;
        stream.read_to_end(&mut prefix)?;
        Ok(prefix)
    });
    let host = machine(TestDialer::to(fixture));
    let mut guest = host.tunnel();
    guest.write_all(PREFIX).unwrap();
    let mut output = Vec::new();
    guest.read_to_end(&mut output).unwrap();
    assert_eq!(output, RESPONSE);
    guest.write_all(SUFFIX).unwrap();
    guest.shutdown(Shutdown::Write).unwrap();
    assert_eq!(
        received.recv_timeout(WAIT).unwrap().unwrap(),
        [PREFIX, SUFFIX].concat(),
        "origin must receive the suffix sent after its own FIN"
    );
    host.gate.join().unwrap();

    let records = host.ledger();
    assert_eq!(records.len(), 2, "one allow and one close: {records:?}");
    assert_eq!(records[0]["host"], "a.example");
    assert_eq!(records[0]["allowed"], true);
    // The vetted address, not the one the test double dialled.
    assert_eq!(records[0]["addr"], "93.184.216.34:443");
    assert!(records[0]["note"].is_null());
    assert_eq!(records[1]["host"], "a.example");
    assert_eq!(records[1]["note"], "closed");
    assert_eq!(records[1]["up"], PREFIX.len() + SUFFIX.len());
    assert_eq!(records[1]["down"], RESPONSE.len());
}

#[test]
#[serial_test::serial]
fn as_many_tunnels_as_the_guest_carries_run_at_once_each_ended_from_its_side() {
    let host = machine(TestDialer::to(spawn_echo_fixture()));
    let tunnels: Vec<_> = (0..TUNNELS).map(|_| host.tunnel()).collect();
    thread::scope(|scope| {
        for (n, guest) in tunnels.iter().enumerate() {
            // Far more than the sockets hold, and unlike its neighbours'.
            let sent: Vec<u8> = (0..=250).cycle().skip(n).take(1 << 20).collect();
            let expected = sent.clone();
            scope.spawn(move || {
                let mut writer = guest;
                writer.write_all(&sent).unwrap();
                guest.shutdown(Shutdown::Write).unwrap();
            });
            scope.spawn(move || {
                let mut reader = guest;
                let mut got = Vec::new();
                reader.read_to_end(&mut got).unwrap();
                assert!(got == expected, "tunnel {n} gave {} bytes", got.len());
            });
        }
    });
    let closed = host.ledger().into_iter().filter(|r| r["note"] == "closed");
    assert_eq!(closed.count(), TUNNELS);
}

#[test]
#[serial_test::serial]
fn a_full_gate_closes_the_next_stream_until_a_tunnel_leaves() {
    let host = machine(TestDialer::default());
    // Incomplete requests hold every place without a dial.
    let mut held: Vec<_> = (0..CAP).map(|_| host.connect()).collect();
    let mut refused = host.connect();
    assert_eq!(refused.read(&mut [0]).unwrap(), 0);
    assert!(closed(&refused));
    drop(held.pop());

    // The gate takes a moment to see its tunnel gone.
    let deadline = std::time::Instant::now() + WAIT;
    let head = loop {
        let mut guest = host.connect();
        let _ = guest.write_all(&connect_request("off-list.example"));
        let mut head = String::new();
        guest.read_to_string(&mut head).unwrap();
        if !head.is_empty() {
            break head;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a closed tunnel must release its place"
        );
        thread::sleep(Duration::from_millis(1));
    };
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
}

#[test]
#[serial_test::serial]
fn a_refusal_reaches_the_guest_and_the_ledger() {
    let prefix = b"CONNECT a.example:443 HTTP/1.1\r\nX-Pad: ";
    let overlong = [
        prefix.as_slice(),
        &vec![b'a'; netgate::connect::HEAD_MAX - prefix.len()],
    ]
    .concat();
    let confused = "archive.ubuntu.com@169.254.169.254";
    let unlisted = refusal("off-list.example");
    let resolving_to = |resolve_to| TestDialer {
        resolve_to,
        ..TestDialer::default()
    };
    let public = || resolving_to(TestDialer::default().resolve_to);
    let link_local = resolving_to(Some("169.254.169.254:443".parse().unwrap()));
    // status, its reason, ledger host, request, dialer, (resolutions, dials)
    let cases = [
        (400, "", "", b"CONNECT a.ex".to_vec(), public(), (0, 0)),
        (431, "", "", overlong, public(), (0, 0)),
        (403, "", "", connect_request(confused), public(), (0, 0)),
        (
            403,
            unlisted.as_str(),
            "off-list.example",
            connect_request("off-list.example"),
            public(),
            (0, 0),
        ),
        (
            403,
            "no public address",
            "a.example",
            connect_request("a.example"),
            link_local,
            (1, 0),
        ),
        (
            502,
            "",
            "a.example",
            connect_request("a.example"),
            resolving_to(None),
            (1, 0),
        ),
        (
            502,
            "",
            "a.example",
            connect_request("a.example"),
            public(),
            (1, 1),
        ),
    ];
    for (status, reason, name, request, dialer, calls) in cases {
        let host = machine(dialer);
        let mut guest = host.connect();
        guest.write_all(&request).unwrap();
        if status == 400 {
            guest.shutdown(Shutdown::Write).unwrap();
        }
        let mut head = String::new();
        guest.read_to_string(&mut head).unwrap();
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
        assert!(head.contains(reason), "{head}");
        assert!(status == 400 || !closed(&guest), "a refusal is no loss");
        assert_eq!(host.calls(), calls, "{head}");

        let records = host.ledger();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0]["host"], name, "{records:?}");
        assert_eq!(records[0]["allowed"], false, "{records:?}");
        assert!(records[0]["addr"].is_null(), "{records:?}");
        assert!(
            head.contains(records[0]["note"].as_str().unwrap()),
            "{records:?}"
        );
    }
}

#[test]
#[serial_test::serial]
fn an_unauditable_proxy_does_not_proxy() {
    let state = OwnDir::for_test("netgate-poisoned").unwrap();
    let dialer = TestDialer::to(spawn_echo_fixture());
    let host = machine_with(dialer, state, AuditLog::poisoned());
    let mut guest = host.connect();
    guest.write_all(&connect_request("a.example")).unwrap();
    let mut said = Vec::new();
    guest.read_to_end(&mut said).unwrap();
    assert_eq!(said, b"", "no 200 without an audit record");
    assert!(closed(&guest));
    assert_eq!(host.calls(), (1, 1));
}

#[test]
#[serial_test::serial]
fn a_stop_ends_every_tunnel_promptly_whatever_it_waits_for() {
    // An incomplete request, an idle tunnel, and a refusal the guest has not left.
    let host = machine(TestDialer::to(spawn_echo_fixture()));
    let mut waiting = host.connect();
    waiting.write_all(b"CONNECT a.example:443").unwrap();
    let idle = host.tunnel();
    let mut refused = host.connect();
    refused
        .write_all(&connect_request("off-list.example"))
        .unwrap();
    answer(&mut refused);
    assert_eq!(host.stop(), Ok(()));
    for mut guest in [waiting, idle, refused] {
        assert_eq!(guest.read(&mut [0]).unwrap(), 0);
        assert!(closed(&guest));
    }
    let mut late = host.connect();
    assert_eq!(late.read(&mut [0]).unwrap(), 0);
    assert!(closed(&late), "a stopped gate admits nothing");

    // Room in a full socket.
    let (fixture, ready, finished) = spawn_flood_fixture();
    let host = machine(TestDialer::to(fixture));
    let _full = host.tunnel();
    ready.recv_timeout(WAIT).unwrap();
    drop(host);
    finished.recv_timeout(WAIT).unwrap().unwrap();
}

#[test]
#[serial_test::serial]
fn an_answer_that_comes_after_the_stop_opens_nothing() {
    let (fixture, received) = spawn_bounded_fixture(|mut stream| {
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).map(|_| bytes)
    });
    for (at, dials) in [(Step::Resolve, 0), (Step::Dial, 1)] {
        let (reached, held) = channel();
        let (resume, resumed) = channel();
        let host = machine(TestDialer {
            hold: Some(Hold {
                at,
                reached,
                resume: Mutex::new(resumed),
            }),
            ..TestDialer::to(fixture)
        });
        let mut guest = host.connect();
        guest.write_all(&connect_request("a.example")).unwrap();
        held.recv_timeout(WAIT).unwrap();
        host.gate.stop();
        resume.send(()).unwrap();

        let records = host.ledger();
        assert!(records.iter().all(|r| r["allowed"] == false), "{records:?}");
        assert_eq!(host.calls().1, dials, "{at:?}");
    }
    assert_eq!(received.recv_timeout(WAIT).unwrap().unwrap(), b"");
}

#[test]
#[serial_test::serial]
fn a_panic_closes_its_tunnel_and_is_reported() {
    let host = machine(TestDialer {
        panic_on_resolve: true,
        ..TestDialer::default()
    });
    let mut guest = host.connect();
    guest.write_all(&connect_request("a.example")).unwrap();
    assert_eq!(guest.read(&mut [0]).unwrap(), 0);
    assert!(closed(&guest));
    let failure = host.stop().unwrap_err();
    assert!(failure.contains("panicked"), "{failure}");
}

#[test]
#[serial_test::serial]
#[cfg(target_os = "linux")]
fn a_stopped_gate_leaves_no_thread() {
    let threads = || {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(|task| std::fs::read_to_string(task.unwrap().path().join("comm")).ok())
            .filter(|name| name.starts_with("netgate-"))
            .count()
    };
    let host = machine(TestDialer::to(spawn_echo_fixture()));
    let _tunnels = [host.tunnel(), host.connect()];
    assert!(threads() > 0);
    drop(host);
    // A thread leaves the table just before it ends.
    let deadline = std::time::Instant::now() + WAIT;
    while threads() > 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "{} threads left",
            threads()
        );
        thread::sleep(Duration::from_millis(1));
    }
}
