//! One-shot deadline callbacks. A callback may re-arm itself to recur.

use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::{CancelCause, ScopeNode};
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

static DAEMON: LazyLock<Arc<Daemon>> = LazyLock::new(start_daemon);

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
    let daemon = &*DAEMON;
    let entry = Entry {
        armed: Arc::new(AtomicBool::new(true)),
        fired: Landed::default(),
    };
    daemon.heap.lock_ignore_poison().push(Scheduled {
        when: Instant::now() + after,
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
    ///
    /// # Panics
    /// If the handle lacks its entry; a live handle always holds one.
    pub fn disarm(mut self) -> Option<Claimed> {
        let Entry { armed, fired } = self.0.take().expect("a live handle holds its entry");
        let disarmed = armed.swap(false, Ordering::AcqRel);
        (!disarmed).then_some(Claimed(fired))
    }
}

/// A firing the daemon claimed before it could be disarmed.
pub struct Claimed(Landed);

impl Claimed {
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

    #[test]
    fn multiple_armed_scopes_each_fire() {
        let one = SessionScope::default().child();
        let two = SessionScope::default().child();
        let _d1 = arm_lifetime(one.clone(), Duration::from_millis(20));
        let _d2 = arm_lifetime(two.clone(), Duration::from_millis(20));

        let mut both = false;
        for _ in 0..200 {
            if one.is_cancelled() && two.is_cancelled() {
                both = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(both, "every armed scope in the heap must fire");
    }

    #[test]
    fn a_claimed_deadline_is_reported() {
        let scope = SessionScope::default().child();
        let claimed = arm_lifetime(scope.clone(), Duration::from_millis(1));
        for _ in 0..200 {
            if scope.is_cancelled() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        claimed.disarm().expect("the daemon has claimed it").wait();
        assert!(scope.is_cancelled());

        let scope = SessionScope::default().child();
        let distant = arm_lifetime(scope.clone(), Duration::from_hours(1));
        assert!(distant.disarm().is_none());
        std::thread::sleep(Duration::from_millis(20));
        assert!(!scope.is_cancelled());
    }

    #[test]
    fn disarmed_deadline_does_not_fire() {
        let scope = SessionScope::default().child();
        drop(arm_lifetime(scope.clone(), Duration::from_millis(20)));
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !scope.is_cancelled(),
            "a disarmed deadline must not fire after the guard is dropped"
        );
    }

    #[test]
    fn kept_deadline_fires_after_handle_dropped() {
        let scope = SessionScope::default().child();
        arm_lifetime(scope.clone(), Duration::from_millis(20)).keep();

        let mut fired = false;
        for _ in 0..200 {
            if scope.is_cancelled() {
                fired = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fired, "a kept deadline must fire though its handle is gone");
        assert_eq!(
            scope.cause(),
            Some(CancelCause::TimedOut),
            "the daemon fires the Deadline cause"
        );
    }

    /// A callback can re-arm itself without deadlocking on the heap lock.
    #[test]
    fn callback_can_rearm_itself() {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        fn rearm(count: &Arc<std::sync::atomic::AtomicUsize>) {
            let n = count.fetch_add(1, Ordering::AcqRel) + 1;
            if n < 3 {
                let next = count.clone();
                arm_callback(Duration::from_millis(15), move || rearm(&next)).keep();
            }
        }

        let first = count.clone();
        arm_callback(Duration::from_millis(15), move || rearm(&first)).keep();

        let mut reached = false;
        for _ in 0..200 {
            if count.load(Ordering::Acquire) >= 3 {
                reached = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            reached,
            "a self-re-arming Run closure must fire each scheduled occurrence"
        );
    }
}
