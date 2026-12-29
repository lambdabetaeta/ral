//! One-shot deadline callbacks. A callback may re-arm itself to recur.

use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{CancelCause, Scope, ScopeNode};
use crate::sync::{CondvarExt as _, LockExt as _};

/// The state a [`Deadline`] and its [`Scheduled`] entry share: `armed` is
/// cleared by a disarm, `fired` signalled once a claimed action has landed.
#[derive(Clone)]
struct Entry {
    armed: Arc<AtomicBool>,
    fired: Landed,
}

/// A scheduled action ordered by earliest `when` first in the max-heap.
/// A disarmed entry is skipped when due.
struct Scheduled {
    when: Instant,
    run: Box<dyn FnOnce() + Send>,
    entry: Entry,
}

/// Set and notified by the daemon once a claimed action has run.
type Landed = Arc<(Mutex<bool>, Condvar)>;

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

/// The shared schedule: the daemon drains it, `arm` feeds it, and the
/// [`Condvar`] cuts the daemon's sleep short when a fresh entry may be sooner
/// than the deadline it is sleeping toward.
struct Daemon {
    heap: Mutex<BinaryHeap<Scheduled>>,
    wake: Condvar,
}

/// Where its thread could not start, the next deadline tries again.
static DAEMON: OnceLock<Arc<Daemon>> = OnceLock::new();

impl Scope {
    /// A child that is timed out once `limit` has passed.
    pub fn child_for(&self, limit: Duration) -> ScopeNode {
        let node = self.child();
        arm_lifetime(node.clone(), limit).keep();
        node
    }
}

/// Cancel `node` with [`CancelCause::TimedOut`] once `after` has elapsed from
/// now.  A run's wall clock arms one of these over its foreground scope.
pub fn arm_lifetime(node: ScopeNode, after: Duration) -> Deadline {
    arm_callback(after, move || node.cancel(CancelCause::TimedOut))
}

/// Invoke `run` once `after` has elapsed from now.
///
/// The callback runs with the heap unlocked and may re-arm itself.
/// It must not block, since it runs on the deadline thread.
pub fn arm_callback(after: Duration, run: impl FnOnce() + Send + 'static) -> Deadline {
    // An instant past what the clock can name never comes.
    let Some(when) = Instant::now().checked_add(after) else {
        return Deadline(None);
    };
    let daemon = DAEMON.get_or_init(start_daemon);
    let entry = Entry {
        armed: Arc::new(AtomicBool::new(true)),
        fired: Landed::default(),
    };
    daemon.heap.lock_ignore_poison().push(Scheduled {
        when,
        run: Box::new(run),
        entry: entry.clone(),
    });
    // This entry may beat the deadline the daemon is sleeping toward.
    daemon.wake.notify_one();
    Deadline(Some(entry))
}

/// A handle to an armed deadline.
///
/// Dropping the handle disarms an unclaimed entry. Use [`Deadline::keep`]
/// to leave the deadline armed.
#[must_use]
pub struct Deadline(Option<Entry>);

impl Deadline {
    /// Leave the deadline armed after consuming its handle. The scheduler
    /// retains the callback and its captures until the deadline is due.
    pub fn keep(mut self) {
        self.0.take();
    }

    /// Return `None` if disarmed, or `Some` if the deadline thread already
    /// claimed the action.
    pub fn disarm(mut self) -> Option<FiringWait> {
        let Entry { armed, fired } = self.0.take()?;
        let disarmed = armed.swap(false, Ordering::AcqRel);
        (!disarmed).then_some(FiringWait(fired))
    }
}

/// A firing the daemon claimed before it could be disarmed.
pub struct FiringWait(Landed);

impl FiringWait {
    /// Block until the claimed action finishes. Do not call from a deadline action.
    pub fn wait(self) {
        let (landed, cv) = &*self.0;
        drop(cv.wait_while_ignore_poison(landed.lock_ignore_poison(), |done| !*done));
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        if let Some(entry) = self.0.take() {
            entry.armed.store(false, Ordering::Release);
        }
    }
}

fn start_daemon() -> Arc<Daemon> {
    let daemon = Arc::new(Daemon {
        heap: Mutex::new(BinaryHeap::new()),
        wake: Condvar::new(),
    });
    let worker = Arc::clone(&daemon);
    std::thread::Builder::new()
        .name("ral-deadline".into())
        .spawn(move || daemon_loop(&worker))
        .expect("spawn deadline daemon");
    daemon
}

/// Recheck the heap after every wake: the next deadline may have changed.
fn daemon_loop(daemon: &Daemon) {
    let mut heap = daemon.heap.lock_ignore_poison();
    loop {
        match heap.peek() {
            None => {
                heap = daemon.wake.wait_ignore_poison(heap);
            }
            Some(next) => {
                let now = Instant::now();
                if next.when <= now {
                    let due = heap.pop().expect("peeked entry vanished");
                    // Never run an entry's effect while holding the schedule:
                    // a `Run` closure may re-arm, which locks this same heap.
                    drop(heap);
                    if due.entry.armed.swap(false, Ordering::AcqRel) {
                        (due.run)();
                        let (landed, cv) = &*due.entry.fired;
                        *landed.lock_ignore_poison() = true;
                        cv.notify_all();
                    }
                    heap = daemon.heap.lock_ignore_poison();
                } else {
                    // Saturating: `now` may have overtaken `when` since the peek.
                    let remaining = next.when.saturating_duration_since(now);
                    heap = daemon.wake.wait_timeout_ignore_poison(heap, remaining).0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::SessionScope;
    use crate::test_helper::NEVER_RETURNS;
    use std::sync::mpsc::channel;

    const SOON: Duration = Duration::from_millis(5);

    /// The daemon fires the sooner of two first, though armed second, and
    /// passes over a disarmed one that was due before both.
    #[test]
    fn deadlines_fire_in_order_and_a_disarmed_one_does_not() {
        let (tx, fired) = channel();
        let arm = |after, name| {
            let tx = tx.clone();
            arm_callback(after, move || tx.send(name).unwrap())
        };
        arm(4 * SOON, "later").keep();
        arm(2 * SOON, "sooner").keep();
        drop(arm(SOON, "dropped"));
        assert!(arm(SOON, "disarmed").disarm().is_none());
        for name in ["sooner", "later"] {
            assert_eq!(fired.recv_timeout(NEVER_RETURNS), Ok(name));
        }
    }

    #[test]
    fn a_child_for_a_time_ends_at_its_limit_or_with_its_parent() {
        let parent = SessionScope::default().child();
        let (timed, long) = (parent.child_for(SOON), parent.child_for(Duration::MAX));
        let cause = crate::test_helper::eventually(NEVER_RETURNS, || timed.cause());
        assert_eq!(cause, Some(CancelCause::TimedOut));
        assert_eq!(long.cause(), None);
        parent.cancel(CancelCause::Interrupted);
        assert_eq!(long.cause(), Some(CancelCause::Interrupted));
    }

    /// A disarm too late to stop its action can wait for it to finish.
    #[test]
    fn a_claimed_deadline_is_reported() {
        let (entered, claimed) = channel();
        let (release, released) = channel::<()>();
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let deadline = arm_callback(SOON, move || {
            entered.send(()).unwrap();
            released.recv().unwrap();
            finished.store(true, Ordering::Release);
        });
        claimed.recv_timeout(NEVER_RETURNS).unwrap();
        let claimed = deadline.disarm().expect("the daemon has claimed it");
        release.send(()).unwrap();
        claimed.wait();
        assert!(done.load(Ordering::Acquire));
    }

    #[test]
    fn a_deadline_past_the_clocks_range_never_fires() {
        assert!(arm_callback(Duration::MAX, || ()).disarm().is_none());
    }

    /// A callback can re-arm itself without deadlocking on the heap lock.
    #[test]
    fn a_callback_can_rearm_itself() {
        fn rearm(left: u32, done: std::sync::mpsc::Sender<()>) {
            match left {
                0 => done.send(()).unwrap(),
                _ => arm_callback(SOON, move || rearm(left - 1, done)).keep(),
            }
        }
        let (tx, done) = channel();
        rearm(3, tx);
        assert_eq!(done.recv_timeout(NEVER_RETURNS), Ok(()));
    }
}
