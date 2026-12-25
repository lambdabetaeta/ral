//! A machine's tunnels: at most [`CAP`] at once, and none once stopped.

use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use guest_abi::ports::TUNNELS;
use ral_core::protocol::channel::WireStream;
use ral_core::sync::{CondvarExt as _, LockExt as _};

use crate::judge::{self, Config, Origin};

const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// More than the guest carries: it may leave a tunnel and open another before the host has left.
const CAP: usize = 2 * TUNNELS;

/// Clones share one table of tunnels.
#[derive(Clone)]
pub struct Gate(Arc<Shared>);

struct Shared {
    config: Config,
    table: Mutex<Table>,
    /// Signalled when a tunnel has closed and left the table.
    left: Condvar,
}

#[derive(Default)]
struct Table {
    stopped: bool,
    panicked: bool,
    tunnels: Vec<Arc<Tunnel>>,
}

/// Both sockets, which nothing duplicates: a guest chooses how many a process holds.
struct Tunnel {
    client: WireStream,
    origin: Origin,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        judge::lose(&self.client);
    }
}

/// A tunnel's place in the table, left when dropped, also by a panic.
struct Seat {
    gate: Gate,
    tunnel: Weak<Tunnel>,
}

impl Seat {
    fn serve(&self, deadline: Instant) {
        if let Some(tunnel) = self.tunnel.upgrade() {
            let Tunnel { client, origin } = &*tunnel;
            judge::serve(client, deadline, &self.gate.0.config, origin);
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut table = self.gate.0.table.lock_ignore_poison();
        table.panicked |= thread::panicking();
        // The last handle, so the tunnel closes before `join` can miss it.
        table
            .tunnels
            .retain(|tunnel| Arc::as_ptr(tunnel) != self.tunnel.as_ptr());
        drop(table);
        self.gate.0.left.notify_all();
    }
}

impl Gate {
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self(Arc::new(Shared {
            config,
            table: Mutex::default(),
            left: Condvar::new(),
        }))
    }

    /// Judge `client` on a thread of its own; close it if the gate is full or stopped, or if the
    /// OS refuses the thread.
    pub fn admit(&self, client: WireStream) {
        let tunnel = Arc::new(Tunnel {
            client,
            origin: Origin::default(),
        });
        let mut table = self.0.table.lock_ignore_poison();
        if table.stopped || table.tunnels.len() >= CAP {
            return;
        }
        let seat = Seat {
            gate: self.clone(),
            tunnel: Arc::downgrade(&tunnel),
        };
        table.tunnels.push(tunnel);
        drop(table);
        let deadline = Instant::now() + HANDSHAKE_DEADLINE;
        // A failed spawn drops the closure, and with it the seat.
        let _ = thread::Builder::new()
            .name("netgate-tunnel".to_owned())
            .spawn(move || seat.serve(deadline));
    }

    /// Shut every tunnel and admit no more. The machine should have ended: a guest may read the
    /// loss of a download as its end.
    pub fn stop(&self) {
        let mut table = self.0.table.lock_ignore_poison();
        table.stopped = true;
        for tunnel in &table.tunnels {
            // Its writes too, or one that waits on the guest would wait on.
            judge::close(|half| tunnel.client.shutdown(half));
            tunnel.origin.close();
        }
    }

    /// Wait until no tunnel is left, which takes as long as a resolver or a dial already begun.
    ///
    /// # Errors
    /// Reports that a tunnel panicked.
    pub fn join(&self) -> Result<(), String> {
        let table = self
            .0
            .left
            .wait_while_ignore_poison(self.0.table.lock_ignore_poison(), |table| {
                !table.tunnels.is_empty()
            });
        if table.panicked {
            Err("a netgate tunnel panicked".to_owned())
        } else {
            Ok(())
        }
    }
}
