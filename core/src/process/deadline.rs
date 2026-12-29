//! One-shot deadline callbacks. A callback may re-arm itself to recur.

use std::collections::BinaryHeap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::sync::{CondvarExt as _, LockExt as _};

/// A scheduled action ordered by earliest `when` first in the max-heap.
/// A disarmed entry is skipped when due.
struct Scheduled {
    when: Instant,
    run: Box<dyn FnOnce() + Send>,
    armed: Arc<AtomicBool>,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        self.when == other.when
    }
}

impl Eq for Scheduled {}

impl Ord for Scheduled {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.when.cmp(&self.when)
    }
}

impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

struct Schedule {
    heap: BinaryHeap<Scheduled>,
    /// Whether the daemon's thread runs.
    runs: bool,
}

/// The shared schedule: the daemon drains it, `arm` feeds it, and the
/// [`Condvar`] wakes the daemon when a fresh entry may beat its current sleep.
static SCHEDULE: (Mutex<Schedule>, Condvar) = (
    Mutex::new(Schedule {
        heap: BinaryHeap::new(),
        runs: false,
    }),
    Condvar::new(),
);

/// The deadline thread, running.
#[derive(Clone, Copy)]
pub struct Deadlines(());

impl Deadlines {
    /// Start the thread, once; a refusal is tried again on the next call.
    ///
    /// # Errors
    /// The system refused the thread.
    pub fn start() -> io::Result<Self> {
        let mut schedule = SCHEDULE.0.lock_ignore_poison();
        if !schedule.runs {
            std::thread::Builder::new()
                .name("ral-deadline".into())
                .spawn(daemon_loop)?;
            schedule.runs = true;
        }
        drop(schedule);
        Ok(Self(()))
    }

    /// Invoke `run` once `after` has elapsed from now.
    ///
    /// The callback runs with the heap unlocked and may re-arm itself.
    /// It must not block, since it runs on the deadline thread.
    pub fn arm(self, after: Duration, run: impl FnOnce() + Send + 'static) -> Deadline {
        // An instant past what the clock can name never comes.
        let Some(when) = Instant::now().checked_add(after) else {
            return Deadline(None);
        };
        let armed = Arc::new(AtomicBool::new(true));
        SCHEDULE.0.lock_ignore_poison().heap.push(Scheduled {
            when,
            run: Box::new(run),
            armed: Arc::clone(&armed),
        });
        // This entry may beat the deadline the daemon is sleeping toward.
        SCHEDULE.1.notify_one();
        Deadline(Some(armed))
    }
}

/// A handle to an armed deadline.
///
/// Dropping the handle disarms an unclaimed entry. Use [`Deadline::keep`]
/// to leave the deadline armed.
#[must_use]
pub struct Deadline(Option<Arc<AtomicBool>>);

impl Deadline {
    /// Leave the deadline armed after consuming its handle. The scheduler
    /// retains the callback and its captures until the deadline is due.
    pub fn keep(mut self) {
        self.0.take();
    }

    /// Disarm the deadline; `false` if the deadline thread already claimed it.
    pub fn disarm(mut self) -> bool {
        self.0
            .take()
            .is_none_or(|armed| armed.swap(false, Ordering::AcqRel))
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        if let Some(armed) = self.0.take() {
            armed.store(false, Ordering::Release);
        }
    }
}

/// Recheck the heap after every wake: the next deadline may have changed.
fn daemon_loop() {
    let (lock, wake) = &SCHEDULE;
    let mut schedule = lock.lock_ignore_poison();
    loop {
        let Some(next) = schedule.heap.peek() else {
            schedule = wake.wait_ignore_poison(schedule);
            continue;
        };
        let remaining = next.when.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            schedule = wake.wait_timeout_ignore_poison(schedule, remaining).0;
            continue;
        }
        let due = schedule.heap.pop().expect("peeked entry vanished");
        // A callback may re-arm, which locks this same schedule.
        drop(schedule);
        if due.armed.swap(false, Ordering::AcqRel) {
            (due.run)();
        }
        schedule = lock.lock_ignore_poison();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helper::NEVER_RETURNS;
    use std::sync::mpsc::channel;

    const SOON: Duration = Duration::from_millis(5);

    fn daemon() -> Deadlines {
        Deadlines::start().expect("the deadline thread")
    }

    /// The daemon fires the sooner of two first, though armed second, and
    /// passes over a disarmed one that was due before both.
    #[test]
    fn deadlines_fire_in_order_and_a_disarmed_one_does_not() {
        let (tx, fired) = channel();
        let arm = |after, name| {
            let tx = tx.clone();
            daemon().arm(after, move || tx.send(name).unwrap())
        };
        arm(4 * SOON, "later").keep();
        arm(2 * SOON, "sooner").keep();
        drop(arm(SOON, "dropped"));
        assert!(arm(SOON, "disarmed").disarm());
        for name in ["sooner", "later"] {
            assert_eq!(fired.recv_timeout(NEVER_RETURNS), Ok(name));
        }
    }

    #[test]
    fn a_claimed_deadline_is_reported() {
        let (entered, claimed) = channel();
        let deadline = daemon().arm(SOON, move || entered.send(()).unwrap());
        claimed.recv_timeout(NEVER_RETURNS).unwrap();
        assert!(!deadline.disarm());
    }

    #[test]
    fn a_deadline_past_the_clocks_range_never_fires() {
        assert!(daemon().arm(Duration::MAX, || ()).disarm());
    }

    /// A callback can re-arm itself without deadlocking on the heap lock.
    #[test]
    fn a_callback_can_rearm_itself() {
        fn rearm(left: u32, done: std::sync::mpsc::Sender<()>) {
            match left {
                0 => done.send(()).unwrap(),
                _ => daemon().arm(SOON, move || rearm(left - 1, done)).keep(),
            }
        }
        let (tx, done) = channel();
        rearm(3, tx);
        assert_eq!(done.recv_timeout(NEVER_RETURNS), Ok(()));
    }
}
