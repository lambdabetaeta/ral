//! The core alone owns smoltcp and the gateway's single CONNECT endpoint.
//! A worker judges each connection; the core never reads application data.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant as StdInstant};

use smoltcp::iface::{Config as IfaceConfig, Interface, SocketHandle, SocketSet};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpCidr, IpListenEndpoint};

use guest_abi::link::{LINK, PROXY_PORT};
use ral_core::protocol::channel::WireStream;
use ral_core::sync::{CondvarExt as _, LockExt as _};

use crate::device::{self, TunDevice};
use crate::judge::{self, Config, Origin};
use crate::pipe::{self, CoreSide, Wake};

const SOCKET_BUF: usize = 16 * 1024;
const WORKER_PANICKED: &str = "a netgate worker panicked";

/// A listener becomes its accepted connection; the pool bounds half-open handshakes.
const LISTENER_POOL: usize = 8;

/// Bounds both opening and open tunnels, independently of half-open handshakes.
const TUNNEL_CAP: usize = 32;

const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// Retirement grace starts after worker completion and output drain, never during tunnelling.
const FIN_GRACE: Duration = Duration::from_secs(30);

fn reap_now(socket_open: bool, worker_done: bool, since_finished: Option<Duration>) -> bool {
    worker_done && (!socket_open || since_finished.is_some_and(|d| d > FIN_GRACE))
}

/// A dirty flag the core thread sleeps on, raised by whatever wakes it.
struct Signal {
    dirty: Mutex<bool>,
    cvar: Condvar,
}

impl Signal {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            dirty: Mutex::new(false),
            cvar: Condvar::new(),
        })
    }

    fn raise(&self) {
        *self.dirty.lock_ignore_poison() = true;
        self.cvar.notify_one();
    }

    fn wait(&self, timeout: Duration) {
        let mut dirty = self.dirty.lock_ignore_poison();
        if !*dirty {
            dirty = self.cvar.wait_timeout_ignore_poison(dirty, timeout).0;
        }
        *dirty = false;
    }
}

/// Publish the origin for stop; start retirement grace only after worker and output end.
struct Connection {
    handle: SocketHandle,
    core: CoreSide,
    origin: Arc<Origin>,
    worker: thread::JoinHandle<()>,
    finished_at: Option<StdInstant>,
}

impl Connection {
    fn wake_for_stop(&self) {
        self.core.abandon();
        self.core.guest_closed();
        self.origin.close();
    }
}

/// Stopping is for good: a stopped session has only workers left to join.
enum Connections {
    Open(Vec<Connection>),
    Stopped(Vec<thread::JoinHandle<()>>),
}

impl Connections {
    fn stop(&mut self) {
        if let Self::Open(open) = self {
            *self = Self::Stopped(
                open.drain(..)
                    .map(|conn| {
                        conn.wake_for_stop();
                        conn.worker
                    })
                    .collect(),
            );
        }
    }
}

pub struct Session {
    stop: device::Stop,
    core: thread::JoinHandle<()>,
    connections: Arc<Mutex<Connections>>,
    failures: Arc<Mutex<Vec<&'static str>>>,
}

impl Session {
    pub fn stop(&self) {
        self.stop.stop();
        self.connections.lock_ignore_poison().stop();
    }

    /// # Errors
    /// Reports worker panics; joining waits for resolver and per-address dial timeouts.
    ///
    /// # Panics
    /// If the core or reader thread panicked.
    pub fn join(self) -> Result<(), String> {
        self.core.join().expect("netgate core thread panicked");
        let mut connections = self.connections.lock_ignore_poison();
        // The core may have ended with the wire, and no stop.
        connections.stop();
        if let Connections::Stopped(workers) = &mut *connections {
            for worker in workers.drain(..) {
                if worker.join().is_err() {
                    self.failures.lock_ignore_poison().push(WORKER_PANICKED);
                }
            }
        }
        drop(connections);
        self.stop.join();
        let failures = self.failures.lock_ignore_poison();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

/// # Errors
/// Reports wire cloning or thread startup failure.
pub fn run(wire: WireStream, config: Config) -> std::io::Result<Session> {
    let signal = Signal::new();
    let wake: Wake = {
        let signal = signal.clone();
        Arc::new(move || signal.raise())
    };
    let (device, stop) = device::spawn(wire, wake.clone())?;

    let connections = Arc::new(Mutex::new(Connections::Open(Vec::new())));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let core_connections = connections.clone();
    let core_failures = failures.clone();

    let core = thread::Builder::new()
        .name("netgate-core".to_string())
        .spawn(move || {
            Core::new(
                device,
                config,
                signal,
                wake,
                core_connections,
                core_failures,
            )
            .run();
        })
        .map_err(|e| std::io::Error::other(format!("could not start the netgate core: {e}")))?;

    Ok(Session {
        stop,
        core,
        connections,
        failures,
    })
}

struct Core {
    iface: Interface,
    device: TunDevice,
    sockets: SocketSet<'static>,
    config: Config,
    pool: Vec<SocketHandle>,
    connections: Arc<Mutex<Connections>>,
    failures: Arc<Mutex<Vec<&'static str>>>,
    /// A final packet needs one more poll before these sockets can be removed.
    pending_removal: Vec<SocketHandle>,
    wake: Wake,
    signal: Arc<Signal>,
}

impl Core {
    fn new(
        mut device: TunDevice,
        config: Config,
        signal: Arc<Signal>,
        wake: Wake,
        connections: Arc<Mutex<Connections>>,
        failures: Arc<Mutex<Vec<&'static str>>>,
    ) -> Self {
        let mut iface_config = IfaceConfig::new(HardwareAddress::Ip);
        iface_config.random_seed = rand_seed();
        let mut iface = Interface::new(iface_config, &mut device, Instant::now());
        iface.update_ip_addrs(|addrs| {
            addrs
                .push(IpCidr::new(LINK.gateway.into(), LINK.prefix))
                .expect("a fresh interface has room for its one address");
        });

        let mut sockets = SocketSet::new(Vec::new());
        let pool = (0..LISTENER_POOL)
            .map(|_| fresh_listener(&mut sockets))
            .collect();

        Self {
            iface,
            device,
            sockets,
            config,
            pool,
            connections,
            failures,
            pending_removal: Vec::new(),
            wake,
            signal,
        }
    }

    fn run(mut self) {
        loop {
            let now = Instant::now();
            self.iface.poll(now, &mut self.device, &mut self.sockets);
            if self.device.failed() {
                break;
            }
            for handle in self.pending_removal.drain(..) {
                self.sockets.remove(handle);
            }

            self.pump_listeners();
            self.pump_connections();

            let wait = self
                .iface
                .poll_delay(now, &self.sockets)
                .map_or(MAX_WAIT, |d| {
                    Duration::from_micros(d.total_micros()).min(MAX_WAIT)
                });
            self.signal.wait(wait);
        }
    }

    fn pump_listeners(&mut self) {
        let handles = std::mem::take(&mut self.pool);
        let mut remaining = Vec::with_capacity(handles.len());
        for handle in handles {
            match self.sockets.get::<tcp::Socket>(handle).state() {
                tcp::State::Listen | tcp::State::SynReceived => remaining.push(handle),
                // A guest may half-close before its first pump: still a connection.
                tcp::State::Established | tcp::State::CloseWait => {
                    self.accept(handle);
                    remaining.push(fresh_listener(&mut self.sockets));
                }
                _ => {
                    self.pending_removal.push(handle);
                    remaining.push(fresh_listener(&mut self.sockets));
                }
            }
        }
        self.pool = remaining;
    }

    /// Under one lock, so that none is opened once a stop has run.
    fn accept(&mut self, handle: SocketHandle) {
        let mut connections = self.connections.lock_ignore_poison();
        if let Connections::Open(open) = &mut *connections
            && open.len() < TUNNEL_CAP
            && let Some(connection) = self.spawn_worker(handle)
        {
            open.push(connection);
            return;
        }
        drop(connections);
        self.sockets.get_mut::<tcp::Socket>(handle).abort();
        self.pending_removal.push(handle);
    }

    /// A worker for `handle`, unless the OS refuses its thread.
    fn spawn_worker(&self, handle: SocketHandle) -> Option<Connection> {
        let (core, worker_pipe) = pipe::new_pipe(self.wake.clone());
        let origin = Arc::new(Origin::default());
        let worker_origin = origin.clone();
        let config = self.config.clone();
        let deadline = StdInstant::now() + HANDSHAKE_DEADLINE;
        let worker = thread::Builder::new()
            .name("netgate-worker".to_string())
            .spawn(move || judge::serve(worker_pipe, deadline, &config, &worker_origin))
            .ok()?;
        Some(Connection {
            handle,
            core,
            origin,
            worker,
            finished_at: None,
        })
    }

    fn pump_connections(&mut self) {
        self.pump_connections_at(StdInstant::now());
    }

    fn pump_connections_at(&mut self, now: StdInstant) {
        let mut buf = [0u8; 4096];
        let mut reaped = Vec::new();
        let mut guard = self.connections.lock_ignore_poison();
        let Connections::Open(connections) = &mut *guard else {
            return;
        };
        let mut i = 0;
        while i < connections.len() {
            let handle = connections[i].handle;
            let reap = {
                let conn = &mut connections[i];
                let socket = self.sockets.get_mut::<tcp::Socket>(handle);

                if socket.can_recv() {
                    let _ = socket.recv(|data| {
                        let n = conn.core.push_from_guest(data);
                        (n, n)
                    });
                }
                if !socket.may_recv() {
                    conn.core.guest_closed();
                }

                if socket.can_send() {
                    let room = (socket.send_capacity() - socket.send_queue()).min(buf.len());
                    let n = conn.core.pull_for_guest(&mut buf[..room]);
                    if n > 0 {
                        let _ = socket.send_slice(&buf[..n]);
                    }
                }

                // TIME-WAIT may still have upload bytes queued for the origin.
                if socket.state() == tcp::State::Closed {
                    conn.wake_for_stop();
                }
                let worker_done = conn.worker.is_finished();
                if conn.core.output_finished() {
                    if socket.may_send() {
                        socket.close();
                    }
                    if worker_done {
                        conn.finished_at.get_or_insert(now);
                    }
                }
                reap_now(
                    socket.is_open(),
                    worker_done,
                    conn.finished_at.map(|t| now.duration_since(t)),
                )
            };
            if reap {
                let socket = self.sockets.get_mut::<tcp::Socket>(handle);
                if socket.is_open() {
                    socket.abort();
                }
                self.pending_removal.push(handle);
                reaped.push(connections.remove(i));
            } else {
                i += 1;
            }
        }
        drop(guard);
        for conn in reaped {
            if conn.worker.join().is_err() {
                self.failures.lock_ignore_poison().push(WORKER_PANICKED);
            }
        }
    }
}

const MAX_WAIT: Duration = Duration::from_millis(200);

fn fresh_listener(sockets: &mut SocketSet<'static>) -> SocketHandle {
    let rx = tcp::SocketBuffer::new(vec![0u8; SOCKET_BUF]);
    let tx = tcp::SocketBuffer::new(vec![0u8; SOCKET_BUF]);
    let mut socket = tcp::Socket::new(rx, tx);
    socket
        .listen(IpListenEndpoint {
            addr: None,
            port: PROXY_PORT,
        })
        .expect("a fresh socket can always listen");
    sockets.add(socket)
}

/// `smoltcp` uses this only to de-predict IPv4 id fields and initial
/// sequence numbers; the low bits of the current time are plenty.
fn rand_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::ledger::AuditLog;
    use crate::vet;
    use ral_core::egress::NetPolicy;
    use smoltcp::wire::IpAddress;
    use std::net::Ipv4Addr;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{self, Receiver, Sender};

    const WAIT: Duration = Duration::from_secs(5);
    const GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);

    fn open(connections: &mut Connections) -> &mut Vec<Connection> {
        let Connections::Open(open) = connections else {
            panic!("the session was stopped");
        };
        open
    }

    struct Tunnel {
        host: SocketHandle,
        guest: SocketHandle,
        uploaded: Receiver<Vec<u8>>,
        finish: Sender<()>,
    }

    struct Harness {
        core: Core,
        guest_device: TunDevice,
        guest_iface: Interface,
        guest_sockets: SocketSet<'static>,
        stops: Vec<device::Stop>,
        now: StdInstant,
    }

    impl Harness {
        fn new() -> Self {
            let (host, guest) = UnixStream::pair().unwrap();
            let (host_device, host_stop) = device::spawn(host.into(), Arc::new(|| {})).unwrap();
            let (mut guest_device, guest_stop) =
                device::spawn(guest.into(), Arc::new(|| {})).unwrap();
            let mut config = IfaceConfig::new(HardwareAddress::Ip);
            config.random_seed = 1;
            let mut guest_iface = Interface::new(config, &mut guest_device, Instant::now());
            guest_iface.update_ip_addrs(|addrs| {
                addrs.push(IpCidr::new(IpAddress::Ipv4(GUEST), 24)).unwrap();
            });
            let core = Core::new(
                host_device,
                Config {
                    policy: Arc::new(NetPolicy::offline()),
                    audit: AuditLog::in_scratch(),
                    dialer: Arc::new(vet::System),
                },
                Signal::new(),
                Arc::new(|| {}),
                Arc::new(Mutex::new(Connections::Open(Vec::new()))),
                Arc::new(Mutex::new(Vec::new())),
            );
            Self {
                core,
                guest_device,
                guest_iface,
                guest_sockets: SocketSet::new(Vec::new()),
                stops: vec![host_stop, guest_stop],
                now: StdInstant::now(),
            }
        }

        fn step(&mut self) {
            self.guest_iface.poll(
                Instant::now(),
                &mut self.guest_device,
                &mut self.guest_sockets,
            );
            self.core.iface.poll(
                Instant::now(),
                &mut self.core.device,
                &mut self.core.sockets,
            );
            for handle in self.core.pending_removal.drain(..) {
                self.core.sockets.remove(handle);
            }
            self.core.pump_connections_at(self.now);
        }

        fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
            let deadline = StdInstant::now() + WAIT;
            loop {
                self.step();
                if done(self) {
                    return;
                }
                assert!(StdInstant::now() < deadline, "pump fixture timed out");
                thread::sleep(Duration::from_millis(1));
            }
        }

        // Only the worker is controlled: handshake, rings, FIN and reaping are real.
        fn tunnel(&mut self, port: u16, expected: &[u8]) -> Tunnel {
            let guest = self.guest_sockets.add(tcp::Socket::new(
                tcp::SocketBuffer::new(vec![0; SOCKET_BUF]),
                tcp::SocketBuffer::new(vec![0; SOCKET_BUF]),
            ));
            self.guest_sockets
                .get_mut::<tcp::Socket>(guest)
                .connect(
                    self.guest_iface.context(),
                    (IpAddress::Ipv4(LINK.gateway), PROXY_PORT),
                    port,
                )
                .unwrap();
            self.until(|h| {
                h.core.pool.iter().any(|&handle| {
                    h.core.sockets.get::<tcp::Socket>(handle).state() == tcp::State::Established
                })
            });
            let index = self
                .core
                .pool
                .iter()
                .position(|&handle| {
                    self.core.sockets.get::<tcp::Socket>(handle).state() == tcp::State::Established
                })
                .unwrap();
            let host = self.core.pool.swap_remove(index);
            self.core.pool.push(fresh_listener(&mut self.core.sockets));
            let (core, pipe) = pipe::new_pipe(Arc::new(|| {}));
            let (uploaded_tx, uploaded) = mpsc::channel();
            let (finish, finish_rx) = mpsc::channel();
            let size = expected.len();
            let worker = thread::spawn(move || {
                let (reader, writer) = pipe.split();
                drop(writer);
                let deadline = StdInstant::now() + WAIT;
                let mut bytes = vec![0; size];
                let mut offset = 0;
                while offset < size {
                    let Ok(n) = reader.read_deadline(&mut bytes[offset..], deadline) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    offset += n;
                }
                if uploaded_tx.send(bytes).is_ok() {
                    let _ = finish_rx.recv_timeout(WAIT);
                }
            });
            open(&mut self.core.connections.lock_ignore_poison()).push(Connection {
                handle: host,
                core,
                origin: Arc::default(),
                worker,
                finished_at: None,
            });
            self.until(|h| {
                h.guest_sockets.get::<tcp::Socket>(guest).state() == tcp::State::CloseWait
            });
            Tunnel {
                host,
                guest,
                uploaded,
                finish,
            }
        }

        fn upload(&mut self, tunnel: &Tunnel, bytes: &[u8]) {
            assert_eq!(
                self.guest_sockets
                    .get_mut::<tcp::Socket>(tunnel.guest)
                    .send_slice(bytes)
                    .unwrap(),
                bytes.len(),
            );
            self.until(|_| match tunnel.uploaded.try_recv() {
                Ok(received) => {
                    assert_eq!(received, bytes);
                    true
                }
                Err(mpsc::TryRecvError::Empty) => false,
                Err(mpsc::TryRecvError::Disconnected) => panic!("upload worker ended early"),
            });
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let workers = {
                let mut connections = self.core.connections.lock_ignore_poison();
                connections.stop();
                match &mut *connections {
                    Connections::Stopped(workers) => std::mem::take(workers),
                    Connections::Open(_) => Vec::new(),
                }
            };
            let deadline = StdInstant::now() + WAIT + WAIT;
            for worker in workers {
                while !worker.is_finished() && StdInstant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(worker.is_finished(), "pump fixture worker did not stop");
                worker.join().unwrap();
            }
            let stops = std::mem::take(&mut self.stops);
            for stop in &stops {
                stop.stop();
            }
            let readers = thread::spawn(move || {
                for stop in stops {
                    stop.join();
                }
            });
            let deadline = StdInstant::now() + WAIT;
            while !readers.is_finished() && StdInstant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            assert!(readers.is_finished(), "pump fixture readers did not stop");
            readers.join().unwrap();
        }
    }

    #[test]
    fn a_connection_ages_only_once_its_worker_ends_and_is_reaped_after_the_grace() {
        let mut h = Harness::new();
        let tunnel = h.tunnel(42000, b"upload after FIN");
        h.now += FIN_GRACE + Duration::from_secs(1);
        h.step();
        {
            let mut connections = h.core.connections.lock_ignore_poison();
            let connection = &open(&mut connections)[0];
            assert!(connection.core.output_finished());
            assert!(!connection.worker.is_finished());
            assert_eq!(connection.finished_at, None);
            drop(connections);
        }
        h.upload(&tunnel, b"upload after FIN");

        tunnel.finish.send(()).unwrap();
        let completed = h.now;
        h.until(|h| {
            open(&mut h.core.connections.lock_ignore_poison())[0].finished_at == Some(completed)
        });
        h.core.pump_connections_at(completed + FIN_GRACE);
        assert_eq!(open(&mut h.core.connections.lock_ignore_poison()).len(), 1);
        assert_eq!(h.core.pending_removal, []);
        h.core
            .pump_connections_at(completed + FIN_GRACE + Duration::from_nanos(1));
        assert!(open(&mut h.core.connections.lock_ignore_poison()).is_empty());
        assert_eq!(h.core.pending_removal, [tunnel.host]);
        assert_eq!(
            h.core.sockets.get::<tcp::Socket>(tunnel.host).state(),
            tcp::State::Closed
        );
        assert!(h.core.failures.lock_ignore_poison().is_empty());
    }

    #[test]
    fn a_stopped_session_accepts_no_connection() {
        let mut h = Harness::new();
        let guest = h.guest_sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; SOCKET_BUF]),
            tcp::SocketBuffer::new(vec![0; SOCKET_BUF]),
        ));
        h.guest_sockets
            .get_mut::<tcp::Socket>(guest)
            .connect(
                h.guest_iface.context(),
                (IpAddress::Ipv4(LINK.gateway), PROXY_PORT),
                42001,
            )
            .unwrap();
        h.until(|h| {
            h.core.pool.iter().any(|&handle| {
                h.core.sockets.get::<tcp::Socket>(handle).state() == tcp::State::Established
            })
        });
        let session = Session {
            stop: h.stops.remove(0),
            core: thread::spawn(|| {}),
            connections: h.core.connections.clone(),
            failures: h.core.failures.clone(),
        };
        // The core was past its last look at the wire when the stop came.
        session.stop();
        h.core.pump_listeners();
        let connections = h.core.connections.lock_ignore_poison();
        assert!(matches!(&*connections, Connections::Stopped(workers) if workers.is_empty()));
        drop(connections);
    }
}
