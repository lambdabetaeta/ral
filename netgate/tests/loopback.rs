#![allow(clippy::disallowed_methods, reason = "test code")]

//! A guest smoltcp stack speaks production framing over a `UnixStream` pair.
//! Resolution is vetted normally; injected dials reach only local fixtures.
//! Tests are serial because thread counts are process-wide.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use smoltcp::iface::{Config as IfaceConfig, Interface, SocketHandle, SocketSet};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};

use ral_core::egress::{Host, NetPolicy};
use ral_core::own::{OwnDir, TestDir};

use guest_abi::link::{LINK, PROXY_PORT};
use netgate::{AuditLog, Config, Dialer, LEDGER, refusal};

const SOCKET_BUF: usize = 8 * 1024;
/// Must match the private `stack::TUNNEL_CAP`.
const TUNNEL_CAP: usize = 32;
const WAIT: Duration = Duration::from_secs(5);

struct GuestSide {
    device: netgate::TunDevice,
    iface: Interface,
    sockets: SocketSet<'static>,
    next_port: u16,
}

impl GuestSide {
    fn new(guest_end: UnixStream) -> Self {
        let (mut device, _stop) =
            netgate::spawn_device(guest_end.into(), Arc::new(|| {})).expect("reader starts");
        let mut config = IfaceConfig::new(HardwareAddress::Ip);
        config.random_seed = 1;
        let mut iface = Interface::new(config, &mut device, Instant::now());
        iface.update_ip_addrs(|addrs| {
            addrs
                .push(IpCidr::new(LINK.address.into(), LINK.prefix))
                .unwrap();
        });
        Self {
            device,
            iface,
            sockets: SocketSet::new(Vec::new()),
            next_port: 40000,
        }
    }

    fn poll(&mut self) {
        self.iface
            .poll(Instant::now(), &mut self.device, &mut self.sockets);
    }

    fn poll_until(&mut self, timeout: Duration, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            self.poll();
            if done(self) {
                return true;
            }
            if std::time::Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn tcp_connect(&mut self, addr: Ipv4Addr, port: u16) -> SocketHandle {
        let socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0u8; SOCKET_BUF]),
            tcp::SocketBuffer::new(vec![0u8; SOCKET_BUF]),
        );
        let handle = self.sockets.add(socket);
        let ctx = self.iface.context();
        self.next_port += 1;
        self.sockets
            .get_mut::<tcp::Socket>(handle)
            .connect(ctx, (IpAddress::Ipv4(addr), port), self.next_port)
            .expect("a fresh socket can always start connecting");
        handle
    }

    fn tcp_state(&self, handle: SocketHandle) -> tcp::State {
        self.sockets.get::<tcp::Socket>(handle).state()
    }

    fn tcp_send(&mut self, handle: SocketHandle, data: &[u8]) {
        let socket = self.sockets.get_mut::<tcp::Socket>(handle);
        let n = socket
            .send_slice(data)
            .expect("a fresh socket has room for this test's payload");
        assert_eq!(n, data.len(), "test payload must fit in one send");
    }

    fn tcp_can_recv(&self, handle: SocketHandle) -> bool {
        self.sockets.get::<tcp::Socket>(handle).can_recv()
    }

    fn tcp_recv(&mut self, handle: SocketHandle) -> Vec<u8> {
        let socket = self.sockets.get_mut::<tcp::Socket>(handle);
        let mut buf = [0u8; 4096];
        let n = socket.recv_slice(&mut buf).unwrap_or(0);
        buf[..n].to_vec()
    }

    fn tcp_close(&mut self, handle: SocketHandle) {
        self.sockets.get_mut::<tcp::Socket>(handle).close();
    }

    fn proxied(&mut self) -> SocketHandle {
        let handle = self.tcp_connect(LINK.gateway, PROXY_PORT);
        assert!(self.poll_until(WAIT, |g| g.tcp_state(handle) == tcp::State::Established));
        handle
    }

    /// The response head, and what came after it.
    fn answer(&mut self, handle: SocketHandle) -> (String, Vec<u8>) {
        let mut response = Vec::new();
        let mut end = None;
        assert!(self.poll_until(WAIT, |g| {
            response.extend(g.tcp_recv(handle));
            end = response.windows(4).position(|w| w == b"\r\n\r\n");
            end.is_some()
        }));
        let rest = response.split_off(end.unwrap() + 4);
        (String::from_utf8(response).unwrap(), rest)
    }

    fn tunnel(&mut self) -> (SocketHandle, Vec<u8>) {
        let handle = self.proxied();
        self.tcp_send(handle, &connect_request("a.example"));
        let (head, rest) = self.answer(handle);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        (handle, rest)
    }

    /// Peer FIN leaves the guest free to send; a refusal closes only the host half.
    fn tcp_peer_closed(&self, handle: SocketHandle) -> bool {
        self.tcp_done(handle)
            || matches!(
                self.tcp_state(handle),
                tcp::State::CloseWait | tcp::State::LastAck | tcp::State::Closing
            )
    }

    /// Leave `handle`'s receive buffer full.
    fn fill(&mut self, handle: SocketHandle) {
        assert!(self.poll_until(WAIT, |g| {
            g.sockets.get::<tcp::Socket>(handle).recv_queue() == SOCKET_BUF
        }));
    }

    /// Count TIME-WAIT as done instead of waiting 2MSL.
    fn tcp_done(&self, handle: SocketHandle) -> bool {
        matches!(
            self.tcp_state(handle),
            tcp::State::Closed | tcp::State::TimeWait
        )
    }
}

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

/// Serves each connection by echoing it.
fn spawn_echo_fixture() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || std::io::copy(&mut &stream, &mut &stream));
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

/// A running session, stopped and joined when dropped.
struct Gate {
    session: Option<netgate::Session>,
    state: TestDir,
    dialer: Arc<TestDialer>,
}

fn harness(dialer: TestDialer) -> (GuestSide, Gate) {
    let state = OwnDir::for_test("netgate").unwrap();
    let audit = AuditLog::for_test(&state);
    harness_with(dialer, state, audit)
}

fn harness_with(dialer: TestDialer, state: TestDir, audit: AuditLog) -> (GuestSide, Gate) {
    let (host_end, guest_end) = UnixStream::pair().unwrap();
    let dialer = Arc::new(dialer);
    let config = Config {
        policy: Arc::new(NetPolicy::for_test(&["a.example"])),
        audit,
        dialer: dialer.clone(),
    };
    let host = Gate {
        session: Some(netgate::run(host_end.into(), config).unwrap()),
        state,
        dialer,
    };
    (GuestSide::new(guest_end), host)
}

impl Gate {
    fn calls(&self) -> (usize, usize) {
        let count = |calls: &AtomicUsize| calls.load(Ordering::SeqCst);
        (count(&self.dialer.resolves), count(&self.dialer.dials))
    }

    /// Stop the session and join it, within `WAIT`.
    fn stop(&mut self) -> Option<Result<(), String>> {
        let session = self.session.take()?;
        session.stop();
        let (tx, rx) = channel();
        thread::spawn(move || tx.send(session.join()));
        Some(
            rx.recv_timeout(WAIT)
                .expect("a stopped session must end promptly"),
        )
    }

    /// The ledger, once the session has ended.
    fn ledger(mut self) -> Vec<serde_json::Value> {
        assert_eq!(self.stop(), Some(Ok(())));
        let text = String::from_utf8(self.state.read(LEDGER).unwrap()).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        if !thread::panicking() {
            assert!(!matches!(self.stop(), Some(Err(_))));
        }
    }
}

#[test]
#[serial_test::serial]
fn only_the_proxy_port_of_the_gateway_answers() {
    let (mut guest, host) = harness(TestDialer::default());
    let direct = guest.tcp_connect(Ipv4Addr::new(93, 184, 216, 34), 443);
    let other_port = guest.tcp_connect(LINK.gateway, 9999);
    // Frames are served in order: once this one is, the two before it were judged.
    guest.proxied();
    assert_eq!(guest.tcp_state(direct), tcp::State::SynSent);
    assert!(guest.tcp_done(other_port), "a port with no listener resets");
    assert_eq!(host.calls(), (0, 0));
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
    let (mut guest, host) = harness(TestDialer::to(fixture));
    let (handle, mut output) = guest.tunnel();
    guest.tcp_send(handle, PREFIX);
    assert!(
        guest.poll_until(WAIT, |g| {
            output.extend(g.tcp_recv(handle));
            g.tcp_peer_closed(handle) && !g.tcp_can_recv(handle)
        }),
        "origin FIN must reach a guest that has not closed its upload"
    );
    assert_eq!(output, RESPONSE);
    assert_eq!(guest.tcp_state(handle), tcp::State::CloseWait);
    guest.tcp_send(handle, SUFFIX);
    guest.tcp_close(handle);
    assert!(guest.poll_until(WAIT, |g| g.tcp_done(handle)));
    assert_eq!(
        received.recv_timeout(WAIT).unwrap().unwrap(),
        [PREFIX, SUFFIX].concat(),
        "origin must receive the suffix sent after its own FIN"
    );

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
fn guest_fin_delivers_a_response_larger_than_the_tunnel_buffers() {
    const REQUEST: &[u8] = b"respond only after request EOF";
    let response: Vec<u8> = (0..251).cycle().take(512 * 1024).collect();
    let expected = response.clone();
    let (fixture, received) = spawn_bounded_fixture(move |mut stream| {
        let mut request = Vec::new();
        stream.read_to_end(&mut request)?;
        stream.write_all(&response)?;
        stream.shutdown(Shutdown::Write)?;
        Ok(request)
    });
    let (mut guest, _host) = harness(TestDialer::to(fixture));
    let (handle, mut output) = guest.tunnel();
    assert!(output.is_empty(), "origin must wait for request EOF");
    guest.tcp_send(handle, REQUEST);
    guest.tcp_close(handle);
    assert!(
        guest.poll_until(Duration::from_secs(10), |g| {
            output.extend(g.tcp_recv(handle));
            g.tcp_done(handle) && !g.tcp_can_recv(handle)
        }),
        "guest FIN must leave the download alive through its final bytes and FIN"
    );
    assert_eq!(output, expected, "the entire response must arrive in order");
    assert_eq!(received.recv_timeout(WAIT).unwrap().unwrap(), REQUEST);
}

#[test]
#[serial_test::serial]
fn a_full_table_refuses_the_next_connection_until_a_reset_frees_a_slot() {
    let (fixture, ready, finished) = spawn_flood_fixture();
    let (mut guest, _host) = harness(TestDialer::to(fixture));
    let (flood, _) = guest.tunnel();
    guest.fill(flood);
    ready.recv_timeout(WAIT).unwrap();

    // Incomplete CONNECTs hold every other slot without dialling the fixture.
    for _ in 1..TUNNEL_CAP {
        guest.proxied();
    }
    let rejected = guest.tcp_connect(LINK.gateway, PROXY_PORT);
    assert!(guest.poll_until(WAIT, |g| g.tcp_done(rejected)));
    guest.sockets.get_mut::<tcp::Socket>(flood).abort();

    // The reset worker may need a few polls to finish; a full table resets without a byte.
    let deadline = std::time::Instant::now() + WAIT;
    let admitted = loop {
        let handle = guest.tcp_connect(LINK.gateway, PROXY_PORT);
        assert!(guest.poll_until(WAIT, |g| {
            g.tcp_state(handle) == tcp::State::Established || g.tcp_done(handle)
        }));
        if guest.tcp_state(handle) == tcp::State::Established {
            guest.tcp_send(handle, &connect_request("off-list.example"));
        }
        assert!(guest.poll_until(WAIT, |g| g.tcp_can_recv(handle) || g.tcp_done(handle)));
        if guest.tcp_can_recv(handle) {
            break handle;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "RST must release its slot"
        );
    };
    let (head, _) = guest.answer(admitted);
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    finished.recv_timeout(WAIT).unwrap().unwrap();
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
        let (mut guest, host) = harness(dialer);
        let handle = guest.proxied();
        guest.tcp_send(handle, &request);
        if status == 400 {
            guest.tcp_close(handle);
        }
        let (head, _) = guest.answer(handle);
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
        assert!(head.contains(reason), "{head}");
        assert!(
            guest.poll_until(WAIT, |g| g.tcp_peer_closed(handle)),
            "{head}"
        );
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
    let (mut guest, host) = harness_with(dialer, state, AuditLog::poisoned());
    let handle = guest.proxied();
    guest.tcp_send(handle, &connect_request("a.example"));
    assert!(guest.poll_until(WAIT, |g| g.tcp_peer_closed(handle)));
    assert!(
        !guest.tcp_can_recv(handle),
        "no 200 without an audit record"
    );
    assert_eq!(host.calls(), (1, 1));
}

#[test]
#[serial_test::serial]
fn stop_ends_the_session_promptly_whatever_its_worker_waits_for() {
    // An incomplete request.
    let (mut guest, host) = harness(TestDialer::default());
    let handle = guest.proxied();
    guest.tcp_send(handle, b"CONNECT a.example:443 HTTP/1.1\r\n");
    guest.poll();
    drop(host);

    // An idle tunnel.
    let (mut guest, host) = harness(TestDialer::to(spawn_echo_fixture()));
    guest.tunnel();
    drop(host);

    // Room in a full ring.
    let (fixture, ready, finished) = spawn_flood_fixture();
    let (mut guest, host) = harness(TestDialer::to(fixture));
    let (handle, _) = guest.tunnel();
    guest.fill(handle);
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
        let (mut guest, host) = harness(TestDialer {
            hold: Some(Hold {
                at,
                reached,
                resume: Mutex::new(resumed),
            }),
            ..TestDialer::to(fixture)
        });
        let handle = guest.proxied();
        guest.tcp_send(handle, &connect_request("a.example"));
        guest.poll();
        held.recv_timeout(WAIT).unwrap();
        host.session.as_ref().unwrap().stop();
        resume.send(()).unwrap();

        let dialer = host.dialer.clone();
        let records = host.ledger();
        assert!(records.iter().all(|r| r["allowed"] == false), "{records:?}");
        assert_eq!(dialer.dials.load(Ordering::SeqCst), dials, "{at:?}");
    }
    assert_eq!(received.recv_timeout(WAIT).unwrap().unwrap(), b"");
}

#[test]
#[serial_test::serial]
fn a_worker_panic_becomes_a_named_session_failure() {
    let (mut guest, mut host) = harness(TestDialer {
        panic_on_resolve: true,
        ..TestDialer::default()
    });
    let handle = guest.proxied();
    guest.tcp_send(handle, &connect_request("a.example"));
    assert!(guest.poll_until(WAIT, |g| g.tcp_peer_closed(handle)));
    let failure = host.stop().unwrap().unwrap_err();
    assert!(failure.contains("panicked"), "{failure}");
}

#[test]
#[serial_test::serial]
#[cfg(target_os = "linux")]
fn repeated_start_stop_leaves_no_thread() {
    let threads = || {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(|task| std::fs::read_to_string(task.unwrap().path().join("comm")).ok())
            .filter(|name| name.starts_with("netgate-"))
            .count()
    };
    for _ in 0..5 {
        drop(harness(TestDialer::default()));
    }
    // A joined thread may stay listed for an instant.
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
