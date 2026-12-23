//! The gate of a command: every connection to its listener is judged against
//! its hosts.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ral_core::egress::{Gate, Hosts, Refused, Route};
use ral_core::sync::{CondvarExt as _, LockExt as _};

use crate::judge::{Client, Config, HANDSHAKE_DEADLINE, Judge, Origin, TUNNEL_CAP};

/// A program chooses how many names it asks for.
const REFUSALS_CAP: usize = 8;

/// The pause after a failed `accept`.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

pub struct CommandGate(Config);

impl CommandGate {
    pub fn new(config: Config) -> Self {
        Self(config)
    }
}

impl Gate for CommandGate {
    fn serve(&self, listener: TcpListener, hosts: Hosts) -> io::Result<Box<dyn Route>> {
        let listener = Arc::new(listener);
        let shared = Arc::new(Shared {
            judge: Judge {
                hosts,
                unlisted,
                config: self.0.clone(),
            },
            state: Mutex::new(State {
                open: true,
                links: Vec::new(),
                refusals: Vec::new(),
            }),
            changed: Condvar::new(),
        });
        let accepting = (shared.clone(), listener.clone());
        thread::Builder::new()
            .name("netgate-accept".to_string())
            .spawn(move || accept(&accepting.0, &accepting.1))?;
        Ok(Box::new(Served { shared, listener }))
    }
}

fn unlisted(host: &str) -> String {
    format!("the grant's `net` does not name '{host}'")
}

struct Shared {
    judge: Judge,
    /// Locked before any link's origin, never after.
    state: Mutex<State>,
    /// Signalled when a link leaves or the route closes.
    changed: Condvar,
}

struct State {
    open: bool,
    links: Vec<Arc<Link>>,
    refusals: Vec<Refused>,
}

/// What closing a live connection takes.
struct Link {
    client: TcpStream,
    origin: Origin,
}

impl Shared {
    fn record(&self, refused: Refused) {
        let refusals = &mut self.state.lock_ignore_poison().refusals;
        if refusals.len() < REFUSALS_CAP && refusals.iter().all(|r| r.host != refused.host) {
            refusals.push(refused);
        }
    }
}

/// A link's place in the table, left when dropped, also by a panic.
struct Seat {
    shared: Arc<Shared>,
    link: Arc<Link>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock_ignore_poison();
        state.links.retain(|link| !Arc::ptr_eq(link, &self.link));
        drop(state);
        self.shared.changed.notify_one();
    }
}

/// This thread alone adds links, so room found before `accept` is still there
/// after it.
fn accept(shared: &Arc<Shared>, listener: &TcpListener) {
    loop {
        let mut state = shared.state.lock_ignore_poison();
        while state.open && state.links.len() >= TUNNEL_CAP {
            state = shared.changed.wait_ignore_poison(state);
        }
        if !state.open {
            return;
        }
        drop(state);
        if let Ok((client, _)) = listener.accept() {
            admit(shared, client);
        } else {
            let state = shared.state.lock_ignore_poison();
            if state.open {
                drop(
                    shared
                        .changed
                        .wait_timeout_ignore_poison(state, ACCEPT_RETRY),
                );
            }
        }
    }
}

/// Serves `client` on its own thread, unless the route has closed.
fn admit(shared: &Arc<Shared>, client: TcpStream) {
    let Ok(watch) = client.try_clone() else {
        return;
    };
    let link = Arc::new(Link {
        client: watch,
        origin: Origin::default(),
    });
    let mut state = shared.state.lock_ignore_poison();
    if !state.open {
        return;
    }
    state.links.push(link.clone());
    drop(state);
    let seat = Seat {
        shared: shared.clone(),
        link,
    };
    let deadline = Instant::now() + HANDSHAKE_DEADLINE;
    // A failed spawn drops the closure, and with it the connection and its seat.
    let _ = thread::Builder::new()
        .name("netgate-worker".to_string())
        .spawn(move || {
            let Seat { shared, link } = &seat;
            shared
                .judge
                .serve(client, deadline, &link.origin, |r| shared.record(r));
        });
}

struct Served {
    shared: Arc<Shared>,
    listener: Arc<TcpListener>,
}

impl Route for Served {
    fn refusals(&self) -> Vec<Refused> {
        self.shared.state.lock_ignore_poison().refusals.clone()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock_ignore_poison();
        state.open = false;
        // On Linux this ends a blocked `accept` and refuses later connections.
        let _ = rustix::net::shutdown(&*self.listener, rustix::net::Shutdown::Both);
        for link in &state.links {
            let _ = link.client.shutdown(Shutdown::Both);
            link.origin.close();
        }
        drop(state);
        self.shared.changed.notify_one();
    }
}

/// A socket's write side, shut when dropped: its clones keep it open.
pub struct WriteHalf(TcpStream);

impl Write for WriteHalf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Drop for WriteHalf {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Write);
    }
}

impl Client for TcpStream {
    type Reader = Self;
    type Writer = WriteHalf;

    fn read_by(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.set_read_timeout(Some(left))?;
        let read = self.read(buf);
        self.set_read_timeout(None)?;
        // A socket reports an elapsed timeout as `WouldBlock`.
        read.map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
            _ => e,
        })
    }

    fn split(self) -> io::Result<(Self, WriteHalf, impl Fn() + Send + Sync)> {
        let reader = self.try_clone()?;
        let watch = self.try_clone()?;
        Ok((reader, WriteHalf(self), move || {
            let _ = watch.shutdown(Shutdown::Both);
        }))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn a_silent_socket_times_out_at_the_deadline_and_keeps_no_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _silent = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut client, _) = listener.accept().unwrap();
        for deadline in [Instant::now() + Duration::from_millis(10), Instant::now()] {
            let error = client.read_by(&mut [0; 1], deadline).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert_eq!(client.read_timeout().unwrap(), None);
        }
    }
}
