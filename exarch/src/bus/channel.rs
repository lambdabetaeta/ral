//! A coalescing queue with `std::sync::mpsc` receive and disconnect semantics.
//! Coalescing bounds a text flood's *entry*, not the queue's *depth*: reserved
//! signals still push one entry apiece, uncapped and undropped.
//!
//! Pushing a `Token`/`Thinking` (concatenate) or `State` (replace) merges into
//! the tail entry iff that tail is the same class and the same agent; every
//! other signal is reserved, always pushed as its own entry, never merged,
//! never dropped. So a token run can never migrate across a `ToolCall` of the
//! same agent, and a flood of one class bounds itself to one growing entry.
//!
//! Past [`MERGE_TEXT_CAP`] a merged entry sheds its oldest text and the shed
//! count rides out as a `Transient::Elided` marker when the entry drains —
//! degradation the user sees, never silence; being a fact about the
//! transport, not the session, it is never durable.

use crate::bus::signal::Signal;
use crate::record::AgentId;
use crate::record::Transient;
use ral_core::sync::{CondvarExt, LockExt};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SendError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// The coalescible class a signal belongs to; `None` is a reserved signal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MergeClass {
    Token,
    Thinking,
    State,
}

fn merge_key(sig: &Signal) -> Option<(AgentId, MergeClass)> {
    match sig {
        Signal::Transient(id, t) => {
            let class = match t {
                Transient::Token(_) => MergeClass::Token,
                Transient::Thinking(_) => MergeClass::Thinking,
                Transient::State(_) => MergeClass::State,
                _ => return None,
            };
            Some((*id, class))
        }
        Signal::Commit(..) | Signal::Born(..) | Signal::Synced { .. } => None,
    }
}

/// The accumulated text of a `Token`/`Thinking` signal.
fn merged_text(sig: &mut Signal) -> Option<&mut String> {
    match sig {
        Signal::Transient(_, Transient::Token(s) | Transient::Thinking(s)) => Some(s),
        Signal::Transient(..) | Signal::Commit(..) | Signal::Born(..) | Signal::Synced { .. } => {
            None
        }
    }
}

fn text_len(sig: &Signal) -> usize {
    match sig {
        Signal::Transient(_, Transient::Token(s) | Transient::Thinking(s)) => s.len(),
        Signal::Transient(..) | Signal::Commit(..) | Signal::Born(..) | Signal::Synced { .. } => 0,
    }
}

/// Cap on a merged `Token`/`Thinking` entry's accumulated text. `State`
/// replaces rather than grows, so it never reaches the cap.
pub(crate) const MERGE_TEXT_CAP: usize = 256 * 1024;

/// One resident entry, plus the bytes shed off its front past
/// [`MERGE_TEXT_CAP`] — zero for `State` and for every reserved signal.
struct QueueEntry {
    signal: Signal,
    elided: u64,
}

#[derive(Default)]
struct BusQueue {
    closed: bool,
    items: VecDeque<QueueEntry>,
    /// Served ahead of `items`, so a marker immediately follows the entry it
    /// describes.
    markers: VecDeque<Signal>,
    /// Resident coalescible bytes, kept incrementally so no reader has to walk
    /// the queue for the figure.
    bytes: usize,
}

impl BusQueue {
    fn push(&mut self, signal: Signal) {
        if let Some(key) = merge_key(&signal)
            && let Some(tail) = self.items.back_mut()
            && merge_key(&tail.signal) == Some(key)
        {
            merge_into(tail, signal, &mut self.bytes);
            return;
        }
        self.bytes += text_len(&signal);
        self.items.push_back(QueueEntry { signal, elided: 0 });
    }
}

/// `tail` is already confirmed to be the same class and agent as `incoming`:
/// text concatenates under the cap, a newer `State` replaces the older in
/// place.
fn merge_into(tail: &mut QueueEntry, mut incoming: Signal, bytes: &mut usize) {
    match merged_text(&mut incoming) {
        Some(add) => {
            let acc = merged_text(&mut tail.signal)
                .expect("merge_key agrees the incoming and tail signals match");
            *bytes += add.len();
            acc.push_str(add);
            if acc.len() > MERGE_TEXT_CAP {
                // Round the cut forward to a char boundary, or the retained
                // tail is no longer valid UTF-8.
                let cut = acc.ceil_char_boundary(acc.len() - MERGE_TEXT_CAP);
                acc.drain(..cut);
                tail.elided += cut as u64;
                *bytes -= cut;
            }
        }
        // `State` in either envelope: supersession, not accumulation.
        None => tail.signal = incoming,
    }
}

fn overflow_note(class: MergeClass, elided: u64) -> String {
    let label = match class {
        MergeClass::Token => "token",
        MergeClass::Thinking => "thinking",
        MergeClass::State => "state",
    };
    format!(
        "presentation bus: elided {elided} B of coalesced {label} output past the {MERGE_TEXT_CAP}-B cap"
    )
}

/// A pending marker first, else the front entry — minting that entry's marker,
/// for the *next* pop, when it shed text.
fn pop_one(q: &mut BusQueue) -> Option<Signal> {
    if let Some(sig) = q.markers.pop_front() {
        return Some(sig);
    }
    let entry = q.items.pop_front()?;
    q.bytes -= text_len(&entry.signal);
    if entry.elided > 0 {
        let (id, class) =
            merge_key(&entry.signal).expect("elided is only ever set on a coalescible entry");
        q.markers.push_back(Signal::Transient(
            id,
            Transient::Elided {
                text: overflow_note(class, entry.elided),
            },
        ));
    }
    Some(entry.signal)
}

struct BusShared {
    state: Mutex<BusQueue>,
    signal: Condvar,
    senders: AtomicUsize,
}

impl BusShared {
    /// Queue updates do not invoke publishers or consumers.
    fn lock(&self) -> MutexGuard<'_, BusQueue> {
        self.state.lock_ignore_poison()
    }

    #[allow(
        clippy::result_large_err,
        reason = "the error returns the undelivered Signal"
    )]
    fn send_signal(&self, sig: Signal) -> Result<(), SendError<Signal>> {
        let mut queue = self.lock();
        if queue.closed || self.senders.load(Ordering::Acquire) == 0 {
            return Err(SendError(sig));
        }
        queue.push(sig);
        drop(queue);
        self.signal.notify_all();
        Ok(())
    }
}

/// The cloneable sender side — the `mpsc::Sender<Signal>` replacement.
pub struct BusSender(Arc<BusShared>);

impl Clone for BusSender {
    fn clone(&self) -> Self {
        self.0.senders.fetch_add(1, Ordering::AcqRel);
        Self(self.0.clone())
    }
}

impl Drop for BusSender {
    fn drop(&mut self) {
        if self.0.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
            // A receiver either sees zero under this lock or parks before
            // we can notify.
            drop(self.0.lock());
            self.0.signal.notify_all();
        }
    }
}

impl BusSender {
    /// Push `sig` under the merge rule and wake a parked receiver; rejected
    /// once the receiver is gone, so a late emitter cannot leak a queue.
    ///
    /// # Errors
    /// Returns `Err(SendError(sig))` when the receiver has been dropped.
    #[cfg(any(test, feature = "test-util"))]
    #[allow(
        clippy::result_large_err,
        reason = "the error returns the undelivered Signal"
    )]
    pub fn send_signal(&self, sig: Signal) -> Result<(), SendError<Signal>> {
        self.0.send_signal(sig)
    }

    pub(crate) fn downgrade(&self) -> WeakSender {
        WeakSender(Arc::downgrade(&self.0))
    }
}

/// A sender that owns neither the queue nor a live sender lease.
pub(crate) struct WeakSender(Weak<BusShared>);

impl WeakSender {
    /// Enqueue only while the receiver is open and a real sender is live.
    #[allow(
        clippy::result_large_err,
        reason = "the error returns the undelivered Signal"
    )]
    pub(crate) fn send_signal(&self, sig: Signal) -> Result<(), SendError<Signal>> {
        let Some(shared) = self.0.upgrade() else {
            return Err(SendError(sig));
        };
        shared.send_signal(sig)
    }
}

/// The single-consumer receiver side — the `mpsc::Receiver<Signal>` replacement.
pub struct BusReceiver(Arc<BusShared>);

impl BusReceiver {
    /// Block until an event arrives or every sender has dropped.
    ///
    /// # Errors
    /// Returns `Err(RecvError)` once the queue is empty and every sender has
    /// dropped.
    pub fn recv(&self) -> Result<Signal, std::sync::mpsc::RecvError> {
        let mut q = self.0.lock();
        loop {
            if let Some(sig) = pop_one(&mut q) {
                return Ok(sig);
            }
            if self.0.senders.load(Ordering::Acquire) == 0 {
                return Err(std::sync::mpsc::RecvError);
            }
            q = self.0.signal.wait_ignore_poison(q);
        }
    }

    /// Non-blocking [`Self::recv`].
    ///
    /// # Errors
    /// Returns `Err(TryRecvError::Empty)` when no event is queued but senders
    /// remain, or `Err(TryRecvError::Disconnected)` when the queue is empty
    /// and every sender has dropped.
    pub fn try_recv(&self) -> Result<Signal, TryRecvError> {
        let mut q = self.0.lock();
        match pop_one(&mut q) {
            Some(sig) => Ok(sig),
            None if self.0.senders.load(Ordering::Acquire) == 0 => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }

    /// Drain the finite queue snapshot, including its overflow markers.
    pub fn drain_pending(&self) -> Vec<Signal> {
        let mut queue = self.0.lock();
        let mut signals = Vec::new();
        while let Some(signal) = pop_one(&mut queue) {
            signals.push(signal);
        }
        signals
    }

    /// [`Self::recv`] bounded by `timeout`.
    ///
    /// # Errors
    /// Returns `Err(RecvTimeoutError::Timeout)` when `timeout` elapses before
    /// an event arrives, or `Err(RecvTimeoutError::Disconnected)` when the
    /// queue is empty and every sender has dropped.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Signal, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut q = self.0.lock();
        loop {
            if let Some(sig) = pop_one(&mut q) {
                return Ok(sig);
            }
            if self.0.senders.load(Ordering::Acquire) == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            let (guard, _) = self.0.signal.wait_timeout_ignore_poison(q, deadline - now);
            q = guard;
        }
    }

    /// Queue depth, a whole merged run counting as one entry — the
    /// `/resources` `bus.depth` figure. Drains nothing and wakes nobody.
    pub fn depth(&self) -> usize {
        let q = self.0.lock();
        q.items.len() + q.markers.len()
    }

    /// Resident merged text — the `/resources` `bus.bytes` figure.
    pub fn bytes(&self) -> usize {
        self.0.lock().bytes
    }
}

impl Drop for BusReceiver {
    fn drop(&mut self) {
        let pending = std::mem::replace(
            &mut *self.0.lock(),
            BusQueue {
                closed: true,
                ..BusQueue::default()
            },
        );
        // A queued birth owns a log reader. Release it outside the queue lock.
        drop(pending);
    }
}

/// Blocking iteration, so `for ev in rx` and `rx.into_iter()` read as they
/// would on an `mpsc::Receiver`.
impl Iterator for BusReceiver {
    type Item = Signal;

    fn next(&mut self) -> Option<Signal> {
        self.recv().ok()
    }
}

/// A fresh queue — the `mpsc::channel()` replacement.
pub fn channel() -> (BusSender, BusReceiver) {
    let shared = Arc::new(BusShared {
        state: Mutex::new(BusQueue::default()),
        signal: Condvar::new(),
        senders: AtomicUsize::new(1),
    });
    (BusSender(shared.clone()), BusReceiver(shared))
}

#[cfg(test)]
mod tests;
