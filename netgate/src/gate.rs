//! A machine's tunnels: at most [`CAP`] at once, and none once stopped.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use guest_abi::ports::TUNNELS;
use guest_abi::tunnel::{OwnedFd, split};
use ral_core::sync::{CondvarExt as _, LockExt as _};

use crate::judge::{self, Config};

const HANDSHAKE_LIMIT: Duration = Duration::from_secs(5);

/// More than the guest carries: it may leave a tunnel and open another before the host has left.
const CAP: usize = 2 * TUNNELS;

/// Clones share one table of tunnels.
#[derive(Clone)]
pub struct Gate(Arc<Shared>);

struct Shared {
    config: Config,
    /// Every wait of a tunnel looks here.
    stopped: Arc<AtomicBool>,
    table: Mutex<Table>,
    /// Signalled when a tunnel has closed and left the table.
    left: Condvar,
}

#[derive(Default)]
struct Table {
    panicked: bool,
    tunnels: usize,
}

/// Releases a tunnel's slot on drop, including during a panic.
struct TunnelSlot(Gate);

impl Drop for TunnelSlot {
    fn drop(&mut self) {
        let mut table = self.0.0.table.lock_ignore_poison();
        table.panicked |= thread::panicking();
        table.tunnels -= 1;
        drop(table);
        self.0.0.left.notify_all();
    }
}

impl Gate {
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self(Arc::new(Shared {
            config,
            stopped: Arc::default(),
            table: Mutex::default(),
            left: Condvar::new(),
        }))
    }

    /// Judge `client` on a thread of its own; close it if the gate is full or stopped, or if the
    /// OS refuses the thread.
    pub fn admit(&self, client: impl Into<OwnedFd>) {
        let Ok((inbound, outbound)) = split(client, Arc::clone(&self.0.stopped)) else {
            return;
        };
        inbound.limit(Some(HANDSHAKE_LIMIT));
        let mut table = self.0.table.lock_ignore_poison();
        if table.tunnels >= CAP || self.0.stopped.load(Ordering::Relaxed) {
            return;
        }
        table.tunnels += 1;
        drop(table);
        let seat = TunnelSlot(self.clone());
        // A failed spawn drops the closure and releases the slot.
        let _ = thread::Builder::new()
            .name("netgate-tunnel".to_owned())
            .spawn(move || {
                let TunnelSlot(gate) = &seat;
                judge::serve(inbound, outbound, &gate.0.config);
            });
    }

    /// End every tunnel and admit no more. The machine should have ended: no last word is said.
    pub fn stop(&self) {
        // Under the lock, so that `join` misses none admitted just before.
        let _table = self.0.table.lock_ignore_poison();
        self.0.stopped.store(true, Ordering::Relaxed);
    }

    /// Wait until no tunnel is left, which takes as long as a resolver or a dial already begun.
    ///
    /// # Errors
    /// Reports that a tunnel panicked.
    pub fn join(&self) -> Result<(), String> {
        let table = self
            .0
            .left
            .wait_while_ignore_poison(self.0.table.lock_ignore_poison(), |table| table.tunnels > 0);
        if table.panicked {
            Err("a netgate tunnel panicked".to_owned())
        } else {
            Ok(())
        }
    }
}
