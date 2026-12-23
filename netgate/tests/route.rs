#![allow(clippy::disallowed_methods, reason = "test code")]

//! Commands speak to their routes over loopback; injected dials reach only
//! local fixtures.
#![cfg(target_os = "linux")]

mod common;

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use ral_core::egress::{Gate as _, Host, Hosts, Refused, Route, Why};
use ral_core::own::{OwnDir, TestDir};

use common::{PUBLIC, connect_request};
use netgate::{AuditLog, CommandGate, Config, Dialer, LEDGER};

/// Only a broken build waits this long.
const WAIT: Duration = Duration::from_secs(20);
/// Must match the private `judge::TUNNEL_CAP`.
const TUNNEL_CAP: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Resolve,
    Dial,
}

/// Reports each step it takes. The channel disconnects once nothing holds the
/// dialer, so no step can follow.
struct TestDialer {
    fixture: SocketAddr,
    resolve_to: Option<SocketAddr>,
    steps: Sender<Step>,
    /// The step that waits to be resumed.
    hold: Option<(Step, Mutex<Receiver<()>>)>,
}

impl TestDialer {
    fn step(&self, step: Step) {
        let _ = self.steps.send(step);
        if let Some((held, resume)) = &self.hold
            && *held == step
        {
            resume.lock().unwrap().recv().unwrap();
        }
    }
}

impl Dialer for TestDialer {
    fn resolve(&self, _host: &Host) -> io::Result<Vec<SocketAddr>> {
        self.step(Step::Resolve);
        Ok(self.resolve_to.into_iter().collect())
    }

    fn dial(&self, _addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        self.step(Step::Dial);
        TcpStream::connect_timeout(&self.fixture, timeout)
    }
}

/// A dialer to `fixture`, by default one with no listener.
fn dialer(fixture: Option<SocketAddr>) -> (TestDialer, Receiver<Step>) {
    let (steps, taken) = channel();
    let dialer = TestDialer {
        fixture: fixture.unwrap_or_else(|| "127.0.0.1:1".parse().unwrap()),
        resolve_to: Some(PUBLIC.parse().unwrap()),
        steps,
        hold: None,
    };
    (dialer, taken)
}

fn gate(dialer: TestDialer) -> (CommandGate, TestDir) {
    let state = OwnDir::for_test("netgate-route").unwrap();
    let config = Config {
        audit: AuditLog::for_test(&state),
        dialer: Arc::new(dialer),
    };
    (CommandGate::new(config), state)
}

fn hosts(names: &[&str]) -> Hosts {
    names
        .iter()
        .map(|name| Host::parse(name).unwrap())
        .collect()
}

fn serve(gate: &CommandGate, names: &[&str]) -> (SocketAddr, Box<dyn Route>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    (addr, gate.serve(listener, hosts(names)).unwrap())
}

fn bounded(stream: TcpStream) -> TcpStream {
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_write_timeout(Some(WAIT)).unwrap();
    stream
}

fn send(addr: SocketAddr, request: &[u8]) -> TcpStream {
    let mut client = bounded(TcpStream::connect(addr).unwrap());
    client.write_all(request).unwrap();
    client
}

/// The response head, read no further than its end.
fn head(client: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

fn assert_ended(client: &mut TcpStream) {
    assert_eq!(rest(client), b"");
}

/// Everything up to the end of file.
fn rest(client: &mut TcpStream) -> Vec<u8> {
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();
    rest
}

fn tunnel(addr: SocketAddr, host: &str) -> TcpStream {
    let mut client = send(addr, &connect_request(host));
    let head = head(&mut client);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    client
}

/// The status line a CONNECT to `host` is refused with.
fn refused(addr: SocketAddr, host: &str) -> String {
    let mut client = send(addr, &connect_request(host));
    let head = head(&mut client);
    assert_ended(&mut client);
    head
}

/// Hands each connection it accepts to the test.
fn origin() -> (SocketAddr, Receiver<TcpStream>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted, connections) = channel();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if accepted.send(bounded(stream)).is_err() {
                return;
            }
        }
    });
    (addr, connections)
}

fn ledger(state: &TestDir) -> Vec<serde_json::Value> {
    String::from_utf8(state.read(LEDGER).unwrap())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_refusal_reaches_the_client_the_ledger_and_the_route() {
    let unlisted = "the grant's `net` does not name 'off-list.example'";
    for case in common::refusals(unlisted) {
        let (mut dialer, steps) = dialer(None);
        dialer.resolve_to = case.resolve_to;
        let (gate, state) = gate(dialer);
        let (addr, route) = serve(&gate, &["a.example"]);
        let mut client = send(addr, &case.request);
        if case.half_close {
            client.shutdown(Shutdown::Write).unwrap();
        }
        let head = head(&mut client);
        let status = format!("HTTP/1.1 {} ", case.status);
        assert!(head.starts_with(&status), "{head}");
        assert!(head.contains(&case.reason), "{head}");

        let noted = route.refusals();
        if case.host.is_empty() {
            assert_eq!(noted, [], "{head}");
        } else {
            let [Refused { host, why }] = &noted[..] else {
                panic!("one refusal: {noted:?}");
            };
            assert_eq!(host.as_str(), case.host);
            match why {
                Why::Unlisted => assert_eq!(case.host, "off-list.example"),
                Why::Failed(reason) => assert!(head.contains(reason), "{head}"),
            }
        }

        assert_eq!(rest(&mut client), b"", "{head}");
        let records = ledger(&state);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0]["host"], case.host, "{records:?}");
        assert_eq!(records[0]["allowed"], false, "{records:?}");
        assert!(records[0]["addr"].is_null(), "{records:?}");
        assert!(
            head.contains(records[0]["note"].as_str().unwrap()),
            "{records:?}"
        );

        drop((gate, route));
        let taken: Vec<Step> = std::iter::from_fn(|| steps.recv_timeout(WAIT).ok()).collect();
        let count = |step| taken.iter().filter(|&&taken| taken == step).count();
        assert_eq!(
            (count(Step::Resolve), count(Step::Dial)),
            case.calls,
            "{head}"
        );
    }
}

#[test]
fn two_routes_of_one_gate_keep_to_their_own_lists() {
    let (origin, _connections) = origin();
    let (gate, _state) = gate(dialer(Some(origin)).0);
    let (first, _first) = serve(&gate, &["a.example"]);
    let (second, _second) = serve(&gate, &["b.example"]);
    for (addr, own, other) in [
        (first, "a.example", "b.example"),
        (second, "b.example", "a.example"),
    ] {
        tunnel(addr, own);
        assert!(refused(addr, other).starts_with("HTTP/1.1 403 "), "{other}");
    }
}

#[test]
fn an_unrecordable_tunnel_gets_no_200() {
    let (origin, connections) = origin();
    let gate = CommandGate::new(Config {
        audit: AuditLog::poisoned(),
        dialer: Arc::new(dialer(Some(origin)).0),
    });
    let (addr, _route) = serve(&gate, &["a.example"]);
    let mut client = send(addr, &connect_request("a.example"));
    assert_ended(&mut client);
    assert_ended(&mut connections.recv_timeout(WAIT).unwrap());
}

/// A route dropped while its worker is held at `step`.
struct Dropped {
    steps: Receiver<Step>,
    client: TcpStream,
    resume: Sender<()>,
    _state: TestDir,
}

fn drop_while_held(step: Step, origin: Option<SocketAddr>) -> Dropped {
    let (mut dialer, steps) = dialer(origin);
    let (resume, resumed) = channel();
    dialer.hold = Some((step, Mutex::new(resumed)));
    let (gate, state) = gate(dialer);
    let (addr, route) = serve(&gate, &["a.example"]);
    drop(gate);
    let client = send(addr, &connect_request("a.example"));
    while steps.recv_timeout(WAIT).unwrap() != step {}

    let (dropped, returned) = channel();
    thread::spawn(move || {
        drop(route);
        dropped.send(())
    });
    returned
        .recv_timeout(WAIT)
        .expect("a route closes while its worker is held");
    Dropped {
        steps,
        client,
        resume,
        _state: state,
    }
}

#[test]
fn a_route_dropped_while_its_resolver_blocks_returns_and_dials_nothing() {
    let mut held = drop_while_held(Step::Resolve, None);
    assert_ended(&mut held.client);
    held.resume.send(()).unwrap();
    assert_eq!(
        held.steps.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn a_route_dropped_while_a_dial_blocks_returns_and_closes_the_origin_that_answers() {
    let (origin, connections) = origin();
    let mut held = drop_while_held(Step::Dial, Some(origin));
    assert_ended(&mut held.client);
    held.resume.send(()).unwrap();
    assert_ended(&mut connections.recv_timeout(WAIT).unwrap());
    assert_eq!(
        held.steps.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn the_clients_half_close_leaves_the_origins_reply_open() {
    let (origin, connections) = origin();
    let (gate, _state) = gate(dialer(Some(origin)).0);
    let (addr, _route) = serve(&gate, &["a.example"]);
    let mut client = tunnel(addr, "a.example");
    let mut server = connections.recv_timeout(WAIT).unwrap();
    client.write_all(b"request").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    assert_eq!(rest(&mut server), b"request");
    server.write_all(b"reply after the request's end").unwrap();
    drop(server);
    assert_eq!(rest(&mut client), b"reply after the request's end");
}

#[test]
fn the_origins_half_close_leaves_the_clients_upload_open() {
    let (origin, connections) = origin();
    let (gate, _state) = gate(dialer(Some(origin)).0);
    let (addr, _route) = serve(&gate, &["a.example"]);
    let mut client = tunnel(addr, "a.example");
    let mut server = connections.recv_timeout(WAIT).unwrap();
    server.write_all(b"reply").unwrap();
    server.shutdown(Shutdown::Write).unwrap();
    assert_eq!(rest(&mut client), b"reply");
    client.write_all(b"upload after the reply's end").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    assert_eq!(rest(&mut server), b"upload after the reply's end");
}

#[test]
fn a_thousand_unlisted_names_leave_the_first_eight_once_each() {
    let (gate, _state) = gate(dialer(None).0);
    let (addr, route) = serve(&gate, &[]);
    for i in (0..10).flat_map(|i| [i, i]).chain(10..1000) {
        refused(addr, &format!("h{i}.example"));
    }
    let noted: Vec<Refused> = route.refusals();
    let first: Vec<Refused> = (0..8)
        .map(|i| Refused {
            host: Host::parse(&format!("h{i}.example")).unwrap(),
            why: Why::Unlisted,
        })
        .collect();
    assert_eq!(noted, first);
}

#[test]
fn a_dropped_route_shuts_a_live_tunnel_and_refuses_later_connections() {
    let (origin, connections) = origin();
    let (gate, _state) = gate(dialer(Some(origin)).0);
    let (addr, route) = serve(&gate, &["a.example"]);
    let mut client = tunnel(addr, "a.example");
    let mut server = connections.recv_timeout(WAIT).unwrap();
    drop(route);
    assert_ended(&mut client);
    assert_ended(&mut server);
    assert_eq!(
        TcpStream::connect(addr).unwrap_err().kind(),
        io::ErrorKind::ConnectionRefused
    );
}

#[test]
fn a_full_table_makes_the_next_connection_wait_for_a_free_place() {
    let (origin, connections) = origin();
    let (gate, _state) = gate(dialer(Some(origin)).0);
    let (addr, _route) = serve(&gate, &["a.example"]);
    let mut tunnels: Vec<(TcpStream, TcpStream)> = (0..TUNNEL_CAP)
        .map(|_| {
            let client = tunnel(addr, "a.example");
            (client, connections.recv_timeout(WAIT).unwrap())
        })
        .collect();

    let mut next = send(addr, &connect_request("off-list.example"));
    next.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    assert_eq!(
        next.read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock,
        "a full table must not serve"
    );
    next.set_read_timeout(Some(WAIT)).unwrap();
    drop(tunnels.pop());
    let head = head(&mut next);
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
}
