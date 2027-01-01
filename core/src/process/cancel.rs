//! Cooperative structured-concurrency cancellation.
//!
//! A scope observes the join of its flag and its ancestors' flags, and of the
//! clocks they read (a time limit, or the signals of this process), subject to
//! cleanup shields. Blocked waits recheck cancellation each [`POLL_SLICE`].
//!
//! A host that must act on a signal hears it through [`forward_ambient`].
//! Shutdown persists for future listeners; interrupts reach listeners
//! registered when the interrupt occurs.

use crate::data::datum::Datum;
use crate::ty::Typed;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use strum::{IntoStaticStr, VariantArray};

use crate::sync::{CondvarExt as _, LockExt as _};

/// Why a [`Scope`] was cancelled.
///
/// The causes escalate `ReaderGone < Interrupted < Cancelled < TimedOut <
/// Terminated < Aborted`; a scope records the highest ever applied to it and
/// never downgrades.  The numeric values are the on-flag encoding, `0`
/// meaning uncancelled.  The variant names are the tags a `` `stopped ``
/// card and `protocol::Ending::Stopped` name a cause by.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    strum::FromRepr,
    Datum,
    Typed,
    VariantArray,
    IntoStaticStr,
)]
#[repr(u8)]
#[strum(serialize_all = "kebab-case")]
pub enum CancelCause {
    /// A pipeline stage's reader stage has already been observed; the
    /// mildest cause; its owner, the collector, forgives it.
    ReaderGone = 1,
    /// Ctrl-C / Esc.
    Interrupted = 2,
    /// A targeted teardown: `cancel <handle>`, a `race` loser reaped, an
    /// `exit` cutting its pipeline's siblings, or a host's failure latch.
    Cancelled = 3,
    /// A wall-clock or lifetime ceiling expired.
    TimedOut = 4,
    /// Session termination or teardown of unobserved pipeline stages.
    Terminated = 5,
    /// Ctrl-\, reaping the session root.
    Aborted = 6,
}

/// Each session shutdown cause uses its [`CancelCause`] encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::FromRepr, Datum, VariantArray)]
#[repr(u8)]
pub enum RootCause {
    /// Its host's own teardown: `IdentityTransport::end`, a socket engine's
    /// session teardown, exarch's `Host::end`.
    Cancelled = CancelCause::Cancelled as u8,
    /// SIGTERM / SIGHUP, as its host forwards them.
    Terminated = CancelCause::Terminated as u8,
    /// Ctrl-`\` (SIGQUIT), as its host forwards it.
    Aborted = CancelCause::Aborted as u8,
}

impl From<RootCause> for CancelCause {
    fn from(cause: RootCause) -> Self {
        match cause {
            RootCause::Cancelled => Self::Cancelled,
            RootCause::Terminated => Self::Terminated,
            RootCause::Aborted => Self::Aborted,
        }
    }
}

/// Maximum wait between the initial teardown signal and the kill.
pub(crate) const TEARDOWN_GRACE: Duration = Duration::from_millis(500);

/// Default time for `guard` cleanup after cancellation (`Run::cleanup_grace`).
pub(crate) const DEFAULT_CLEANUP_GRACE: Duration = Duration::from_secs(5);

impl CancelCause {
    /// The diagnostic text for this cancellation cause.
    pub fn message(self) -> &'static str {
        match self {
            Self::ReaderGone => "its reader ended",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed out",
            Self::Terminated => "terminated",
            Self::Aborted => "aborted",
        }
    }
}

// ── The ambient causes ─────────────────────────────────────────────────────

/// The strongest cause that ends this process, a [`CancelCause`]'s code.
/// Absolute and one-way, so a signal delivered before a host listens still
/// reaches it.
pub(super) static ENDING: AtomicU8 = AtomicU8::new(0);

/// Interrupts raised so far.  Only its own modification order is load-bearing:
/// it orders each interrupt against a listener's registration or a scope's
/// making.
static INTERRUPTS: AtomicU64 = AtomicU64::new(0);

/// Clear the shutdown request and its count between tests sharing this process.
#[cfg(test)]
pub(crate) fn clear_root_request() {
    ENDING.store(0, Ordering::Release);
    super::signal::ESCALATION.store(0, Ordering::Relaxed);
}

// ── Forwarding the ambient causes ──────────────────────────────────────────

/// A process-wide request for a run interrupt or session shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ambient {
    Interrupt,
    Root(RootCause),
}

impl Ambient {
    /// The cause a scope hearing this records.
    pub(crate) fn cause(self) -> CancelCause {
        match self {
            Self::Interrupt => CancelCause::Interrupted,
            Self::Root(cause) => cause.into(),
        }
    }

    /// Raise this for the scopes that read it and for every listener.
    ///
    /// Async-signal-safe: one atomic read-modify-write and a reaper `kick`,
    /// itself one `write(2)` on Unix.
    pub(crate) fn raise(self) {
        match self {
            Self::Interrupt => {
                INTERRUPTS.fetch_add(1, Ordering::Release);
            }
            Self::Root(cause) => {
                ENDING.fetch_max(cause as u8, Ordering::Release);
            }
        }
        super::reaper::kick();
    }
}

/// A forwarder's high-water marks: the interrupts and the root request it has
/// already passed on.
struct Listener {
    interrupts_heard: u64,
    root_heard: u8,
    tx: std::sync::mpsc::Sender<Ambient>,
}

static LISTENERS: Mutex<Vec<(u64, Listener)>> = Mutex::new(Vec::new());

/// Forward ambient causes on a dedicated thread.
///
/// Deliver the current shutdown request and subsequent interrupts. Dropping
/// the guard unregisters the listener and joins the thread after it drains
/// queued callbacks.
///
/// The callback must not destroy its own guard or wait on resources held by
/// the guard's dropping owner.
///
/// # Errors
/// If the reaper or the forwarding thread cannot be started.
pub fn forward_ambient(
    forward: impl Fn(Ambient) + Send + 'static,
) -> std::io::Result<AmbientForward> {
    #[cfg(unix)]
    super::reaper::ensure_installed()?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("ral-signals".into())
        .spawn(move || rx.iter().for_each(forward))?;
    let listener = Listener {
        interrupts_heard: INTERRUPTS.load(Ordering::Acquire),
        root_heard: 0,
        tx,
    };
    LISTENERS.lock_ignore_poison().push((id, listener));
    scan_ambient();
    Ok(AmbientForward {
        id,
        thread: Some(thread),
    })
}

/// Pass each listener what was raised since it last heard; interrupts raised
/// together pass on as one.  Run on every reaper kick, so a signal handler's
/// raise arrives here off signal context.
pub(crate) fn scan_ambient() {
    let interrupts = INTERRUPTS.load(Ordering::Acquire);
    let root = ENDING.load(Ordering::Acquire);
    for (_, l) in LISTENERS.lock_ignore_poison().iter_mut() {
        if interrupts > l.interrupts_heard {
            l.interrupts_heard = interrupts;
            let _ = l.tx.send(Ambient::Interrupt);
        }
        if root > l.root_heard {
            l.root_heard = root;
            if let Some(cause) = RootCause::from_repr(root) {
                let _ = l.tx.send(Ambient::Root(cause));
            }
        }
    }
}

/// A registered [`forward_ambient`]; dropping it unregisters, drains queued
/// callbacks, and waits for their captures to be released.
///
/// A callback must not destroy this guard or wait on resources held by its
/// dropping owner.
#[must_use]
pub struct AmbientForward {
    id: u64,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for AmbientForward {
    fn drop(&mut self) {
        LISTENERS
            .lock_ignore_poison()
            .retain(|(id, _)| *id != self.id);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A scope node's identity: the name a stop carries for its owner.
#[derive(Clone)]
pub struct ScopeId(Arc<Vertex>);

impl PartialEq for ScopeId {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ScopeId {}

impl std::fmt::Debug for ScopeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ScopeId({:p})", Arc::as_ptr(&self.0))
    }
}

/// Cancellation in force on a scope, named for the node that owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cancellation {
    pub cause: CancelCause,
    pub(crate) owner: ScopeId,
}

impl std::fmt::Display for Cancellation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.cause.message())
    }
}

impl std::error::Error for Cancellation {}

/// Every sliced wait's period: a blocked wait re-reads its scope this often.
pub(crate) const POLL_SLICE: Duration = Duration::from_millis(10);

/// Wait for `ended` or `deadline`, checking each [`POLL_SLICE`].
/// Teardown waits independently of the caller's cancellation.
pub(crate) fn wait_ended(deadline: Instant, ended: impl Fn() -> bool) {
    loop {
        let seen = endings();
        if ended() {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        sleep_past(seen, left.min(POLL_SLICE));
    }
}

/// The publications so far in this process, and the bell for the next.
static ENDINGS: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

/// Count a publication and wake every sleeper. A hint: not all endings ring.
pub(crate) fn note_ending() {
    *ENDINGS.0.lock_ignore_poison() += 1;
    ENDINGS.1.notify_all();
}

/// Read before sweeping the witnesses, so that an ending published during the
/// sweep cuts the following [`sleep_past`] short.
pub(crate) fn endings() -> u64 {
    *ENDINGS.0.lock_ignore_poison()
}

/// Sleep for `slice`, or less once the count has moved past `seen`. May also
/// wake spuriously.
pub(crate) fn sleep_past(seen: u64, slice: Duration) {
    let count = ENDINGS.0.lock_ignore_poison();
    if *count == seen {
        drop(ENDINGS.1.wait_timeout_ignore_poison(count, slice));
    }
}

#[derive(Debug)]
struct Vertex {
    flag: AtomicU8,
    /// The instant the flag first rose, set in the act that raised it: a
    /// shield's budget runs from the earliest of these on its chain.
    cancelled_at: OnceLock<Instant>,
    parent: Option<Arc<Self>>,
    /// `Some(grace)` on a cleanup's node: masked for `grace` from the strike.
    shield: Option<Duration>,
    clock: Option<Clock>,
}

/// What strikes a node besides its owner.
#[derive(Debug, Clone, Copy)]
enum Clock {
    /// `TimedOut`, from this instant on.
    Until(Instant),
    /// The cause in `ENDING`.
    Process,
    /// `Interrupted`, once `INTERRUPTS` has passed this count.
    Interrupts(u64),
    /// What strikes any node above, whatever shields it.
    Above,
}

/// The joined cause, the outermost node attaining it, and the earliest strike.
struct EffectiveCancel<'a> {
    cause: CancelCause,
    node: &'a Arc<Vertex>,
    since: Instant,
}

fn join<'a>(
    a: Option<EffectiveCancel<'a>>,
    b: Option<EffectiveCancel<'a>>,
) -> Option<EffectiveCancel<'a>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(EffectiveCancel {
            since: a.since.min(b.since),
            ..if a.cause >= b.cause { a } else { b }
        }),
        (a, b) => a.or(b),
    }
}

/// `node` and then the nodes above it.
fn ancestry(node: &Arc<Vertex>) -> impl Iterator<Item = &Arc<Vertex>> {
    std::iter::successors(Some(node), |n| n.parent.as_ref())
}

/// This node's own strike.
fn struck(node: &Arc<Vertex>) -> Option<EffectiveCancel<'_>> {
    let hit = |cause, since| EffectiveCancel { cause, node, since };
    let flag = CancelCause::from_repr(node.flag.load(Ordering::Acquire)).map(|cause| {
        // `cancelled_at` is set before the flag's release store.
        let at = node.cancelled_at.get();
        hit(cause, *at.expect("a struck node has its instant"))
    });
    // A signal's instant is that of its first reading, so a shield's grace ends.
    let read = |cause| hit(cause, *node.cancelled_at.get_or_init(now));
    let clocked = node.clock.and_then(|clock| match clock {
        Clock::Until(until) => (now() >= until).then(|| hit(CancelCause::TimedOut, until)),
        Clock::Process => CancelCause::from_repr(ENDING.load(Ordering::Acquire)).map(read),
        Clock::Interrupts(seen) => {
            (INTERRUPTS.load(Ordering::Acquire) > seen).then(|| read(CancelCause::Interrupted))
        }
        // From the inside out, so that the outermost wins a tie.
        Clock::Above => ancestry(node)
            .skip(1)
            .map(struck)
            .fold(None, |below, above| join(above, below)),
    });
    join(flag, clocked)
}

fn now() -> Instant {
    #[cfg(test)]
    if let Some(instant) = TEST_NOW.with(std::cell::Cell::get) {
        return instant;
    }
    Instant::now()
}

#[cfg(test)]
std::thread_local! {
    static TEST_NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// A fixed cancellation clock for synchronous tests on this thread.
#[cfg(test)]
#[must_use]
pub(crate) struct TestClock {
    previous: Option<Instant>,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(test)]
impl TestClock {
    pub(crate) fn enter(instant: Instant) -> Self {
        Self {
            previous: TEST_NOW.with(|clock| clock.replace(Some(instant))),
            _not_send: std::marker::PhantomData,
        }
    }

    pub(crate) fn advance(duration: Duration) {
        TEST_NOW.with(|clock| {
            let instant = clock.get().expect("advance requires an active test clock");
            clock.set(Some(instant + duration));
        });
    }
}

#[cfg(test)]
impl Drop for TestClock {
    fn drop(&mut self) {
        TEST_NOW.with(|clock| clock.set(self.previous));
    }
}

/// Fold the chain from the root. A shield masks ancestor causes below
/// `Aborted` until `since + grace`.
fn resolve(scope: &Arc<Vertex>) -> Option<EffectiveCancel<'_>> {
    // An unstruck chain is clear whatever its shields.
    if ancestry(scope).all(|n| struck(n).is_none()) {
        return None;
    }
    let chain: Vec<_> = ancestry(scope).collect();
    chain.iter().rev().fold(None, |above, &node| {
        let above = above.filter(|j| {
            node.shield
                .is_none_or(|grace| j.cause >= CancelCause::Aborted || now() >= j.since + grace)
        });
        join(above, struck(node))
    })
}

fn mint(
    parent: Option<&Arc<Vertex>>,
    shield: Option<Duration>,
    clock: Option<Clock>,
) -> Arc<Vertex> {
    Arc::new(Vertex {
        flag: AtomicU8::new(0),
        cancelled_at: OnceLock::new(),
        parent: parent.cloned(),
        shield,
        clock,
    })
}

/// A read-only view of cancellation along a scope chain. Each node's
/// cause can only increase in the [`CancelCause`] order.
#[derive(Debug, Clone)]
pub struct Scope(Arc<Vertex>);

impl Scope {
    /// A node nested under this scope; writing it touches only itself.
    pub fn child(&self) -> ScopeNode {
        ScopeNode(Self(mint(Some(&self.0), None, None)))
    }

    /// A child that is timed out once `limit` has passed.
    pub fn child_for(&self, limit: Duration) -> ScopeNode {
        let clock = now().checked_add(limit).map(Clock::Until);
        ScopeNode(Self(mint(Some(&self.0), None, clock)))
    }

    /// A child that the next interrupt of this process stops.
    pub(crate) fn until_interrupted(&self) -> ScopeNode {
        let clock = Clock::Interrupts(INTERRUPTS.load(Ordering::Acquire));
        ScopeNode(Self(mint(Some(&self.0), None, Some(clock))))
    }

    /// A cleanup's scope: masked against every ancestor cause below `Aborted`
    /// for `grace` from the chain's strike, or for the nearest enclosing
    /// shield's grace if that is shorter.  A view only, so nothing writes it.
    pub(crate) fn shielded(&self, grace: Duration) -> Self {
        let enclosing = ancestry(&self.0).find_map(|n| n.shield);
        Self(mint(
            Some(&self.0),
            Some(enclosing.map_or(grace, |e| e.min(grace))),
            None,
        ))
    }

    /// This scope without the shields above it: a cleanup may go on, and what it
    /// asks of others is over.
    pub fn unshielded(&self) -> Self {
        Self(mint(Some(&self.0), None, Some(Clock::Above)))
    }

    /// Whether this scope is `above` or nested under it.
    #[cfg(unix)]
    pub(crate) fn lies_under(&self, above: &Self) -> bool {
        ancestry(&self.0).any(|n| Arc::ptr_eq(n, &above.0))
    }

    /// True if anything in this scope's join is in force.
    pub fn is_cancelled(&self) -> bool {
        self.in_force().is_some()
    }

    /// The strongest [`CancelCause`] in this scope's join, or `None`.
    pub fn cause(&self) -> Option<CancelCause> {
        self.in_force().map(|c| c.cause)
    }

    /// Observe the cancellation in force, named for its owner.
    ///
    /// # Errors
    /// The strongest cause and the outermost node attaining it.
    pub fn poll(&self) -> Result<(), Cancellation> {
        self.in_force().map_or(Ok(()), Err)
    }

    /// The strongest cause in force and the node that attained it.
    pub(crate) fn in_force(&self) -> Option<Cancellation> {
        resolve(&self.0).map(|j| Cancellation {
            cause: j.cause,
            owner: ScopeId(Arc::clone(j.node)),
        })
    }

    pub fn id(&self) -> ScopeId {
        ScopeId(Arc::clone(&self.0))
    }
}

/// A scope node with write access.
#[derive(Debug, Clone)]
pub struct ScopeNode(Scope);

impl std::ops::Deref for ScopeNode {
    type Target = Scope;
    fn deref(&self) -> &Scope {
        &self.0
    }
}

impl ScopeNode {
    /// Publish the cancellation instant before the flag.
    pub fn cancel(&self, cause: CancelCause) {
        let v = &self.0.0;
        v.cancelled_at.get_or_init(now);
        v.flag.fetch_max(cause as u8, Ordering::Release);
    }
}

/// Session cancellation reaches both runs and loose workers. The root's
/// writable node stays private.
#[derive(Debug, Clone)]
pub struct SessionScope(ScopeNode);

impl SessionScope {
    /// Mint a fresh session root.
    pub(crate) fn new() -> Self {
        Self(ScopeNode(Scope(mint(None, None, None))))
    }

    /// The root of all this process does: a signal that ends the process ends it.
    pub fn of_process() -> Self {
        Self(ScopeNode(Scope(mint(None, None, Some(Clock::Process)))))
    }

    /// Record `cause` on the root, reaching the foreground run and every
    /// worker at once.
    pub fn cancel(&self, cause: RootCause) {
        self.0.cancel(cause.into());
    }
}

impl std::ops::Deref for SessionScope {
    type Target = Scope;
    fn deref(&self) -> &Scope {
        &self.0
    }
}

impl Default for SessionScope {
    fn default() -> Self {
        Self::new()
    }
}

/// A scope of this process that lasts until the next signal to it.
pub fn until_a_signal() -> ScopeNode {
    SessionScope::of_process().until_interrupted()
}

/// Serialize access across tests, recovering the lock after a panic.
#[cfg(test)]
pub(crate) struct Serial(std::sync::Mutex<()>);

#[cfg(test)]
impl Serial {
    pub(crate) const fn new() -> Self {
        Self(std::sync::Mutex::new(()))
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        crate::sync::LockExt::lock_ignore_poison(&self.0)
    }
}

/// Serializes every test in the ral-core binary that touches the ambient causes
/// — by raising one, or by listening for them: a raise beside a concurrent
/// listener would reach it.
#[cfg(test)]
pub(crate) static REQUEST_SERIAL: Serial = Serial::new();

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn a_teardown_wait_ends_at_its_witness_or_its_deadline() {
        let start = Instant::now();
        wait_ended(start + POLL_SLICE, || false);
        assert!(start.elapsed() >= POLL_SLICE);

        let looks = std::cell::Cell::new(0);
        wait_ended(start + Duration::from_hours(1), || {
            looks.set(looks.get() + 1);
            looks.get() == 3
        });
        assert_eq!(looks.get(), 3);
    }

    #[test]
    fn a_sleep_ends_at_an_ending_it_has_not_counted() {
        let bound = crate::test_helper::NEVER_RETURNS;
        let seen = endings();
        let start = Instant::now();
        let ringer = std::thread::spawn(note_ending);
        sleep_past(seen, 2 * bound);
        ringer.join().unwrap();
        // Counted by now, so this one does not sleep at all.
        sleep_past(seen, 2 * bound);
        assert!(start.elapsed() < bound);
    }

    /// The escalation order being total is what makes `fetch_max` on the flag
    /// byte mean "never downgrade".
    #[test]
    fn cause_encoding_roundtrips_and_orders() {
        let causes = [
            CancelCause::ReaderGone,
            CancelCause::Interrupted,
            CancelCause::Cancelled,
            CancelCause::TimedOut,
            CancelCause::Terminated,
            CancelCause::Aborted,
        ];
        for pair in causes.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{:?} must rank below {:?}",
                pair[0],
                pair[1]
            );
        }
        for cause in causes {
            assert_eq!(
                CancelCause::from_repr(cause as u8),
                Some(cause),
                "{cause:?} must round-trip through its flag encoding"
            );
        }
        assert_eq!(CancelCause::from_repr(0), None, "0 means uncancelled");
    }

    /// A strike reaches the node's descendants alone, whenever they are minted:
    /// a run's interrupt spares a worker beside it, and a shutdown does not.
    #[test]
    fn a_worker_is_spared_the_interrupt_and_hears_the_shutdown() {
        let root = SessionScope::new();
        let (frame, worker) = (root.child().child(), root.child());
        frame.cancel(CancelCause::Interrupted);
        assert_eq!(frame.child().cause(), Some(CancelCause::Interrupted));
        assert_eq!((root.cause(), worker.cause()), (None, None));
        root.cancel(RootCause::Terminated);
        assert_eq!(worker.cause(), Some(CancelCause::Terminated));
    }

    /// A root cause escalates as the cause it records, so `ENDING`'s
    /// `fetch_max` keeps the strongest.
    #[test]
    fn a_root_cause_is_encoded_as_its_cause() {
        for &root in RootCause::VARIANTS {
            assert_eq!(root as u8, CancelCause::from(root) as u8, "{root:?}");
        }
    }

    fn pair() -> (ScopeNode, ScopeNode) {
        let parent = SessionScope::default().child();
        let node = parent.child();
        (parent, node)
    }

    #[test]
    fn a_poll_names_the_outermost_node_attaining_the_join() {
        use CancelCause::{Cancelled, Interrupted};
        for (above, below, cause, parents) in [
            (Interrupted, Interrupted, Interrupted, true),
            (Cancelled, Interrupted, Cancelled, true),
            (Interrupted, Cancelled, Cancelled, false),
        ] {
            let (parent, child) = pair();
            parent.cancel(above);
            child.cancel(below);
            let owner = if parents { parent.id() } else { child.id() };
            assert_eq!(child.poll(), Err(Cancellation { cause, owner }));
        }
    }

    #[test]
    fn a_shield_never_masks_a_descendants_own_flag() {
        let (parent, node) = pair();
        let s = node.shielded(Duration::from_secs(1));
        let inner = s.child();
        parent.cancel(CancelCause::Interrupted);
        inner.cancel(CancelCause::ReaderGone);
        assert_eq!(
            inner.in_force(),
            Some(Cancellation {
                cause: CancelCause::ReaderGone,
                owner: inner.id(),
            })
        );
    }

    const GRACE: Duration = Duration::from_secs(1);

    #[test]
    fn an_unshielded_view_hears_what_its_shields_mask() {
        let _clock = TestClock::enter(Instant::now());
        let (parent, node) = pair();
        let inner = node.shielded(GRACE).child();
        let view = inner.unshielded();
        parent.cancel(CancelCause::Interrupted);
        node.cancel(CancelCause::Cancelled);
        let heard = (inner.cause(), view.cause());
        assert_eq!(heard, (None, Some(CancelCause::Cancelled)));
    }

    /// A cleanup's grace runs from the first strike on its chain, by whichever
    /// node, and neither a later shield nor a stronger cause renews it.
    #[test]
    fn a_stronger_cause_keeps_the_first_strike() {
        use CancelCause::{Cancelled, Interrupted};
        for (second_on_parent, second, cause) in [
            (true, Cancelled, Cancelled),
            (false, Cancelled, Cancelled),
            (false, Interrupted, Interrupted),
        ] {
            let _clock = TestClock::enter(Instant::now());
            let (parent, node) = pair();
            let shield = node.shielded(GRACE);
            parent.cancel(Interrupted);
            assert_eq!(shield.cause(), None, "within the grace");
            assert_eq!(node.cause(), Some(Interrupted));
            TestClock::advance(GRACE / 2);
            if second_on_parent { &parent } else { &node }.cancel(second);
            let later = node.shielded(GRACE);
            assert_eq!((shield.cause(), later.cause()), (None, None));
            TestClock::advance(GRACE / 2);
            for spent in [shield, later] {
                assert_eq!(spent.cause(), Some(cause), "{second:?}");
            }
        }
    }

    #[test]
    fn a_limited_scope_times_out_at_its_limit_and_joins_its_parent() {
        use CancelCause::{Aborted, Interrupted, TimedOut};
        let start = Instant::now();
        let _clock = TestClock::enter(start);
        let parent = SessionScope::default().child();
        let timed = parent.child_for(GRACE);
        let endless = parent.child_for(Duration::MAX);
        assert_eq!(timed.cause(), None);
        TestClock::advance(2 * GRACE);
        assert_eq!(
            timed.poll(),
            Err(Cancellation {
                cause: TimedOut,
                owner: timed.id()
            })
        );
        assert_eq!(endless.cause(), None);
        assert_eq!(
            resolve(&timed.0.0).map(|joined| joined.since),
            Some(start + GRACE)
        );
        parent.cancel(Interrupted);
        assert_eq!(timed.cause(), Some(TimedOut));
        assert_eq!(endless.cause(), Some(Interrupted));
        parent.cancel(Aborted);
        assert_eq!(timed.cause(), Some(Aborted));
    }

    #[test]
    fn a_nested_shield_ends_with_its_enclosing_one() {
        let _clock = TestClock::enter(Instant::now());
        let (parent, node) = pair();
        let inner = node.shielded(GRACE).shielded(10 * GRACE);
        parent.cancel(CancelCause::Interrupted);
        assert_eq!(inner.cause(), None);
        TestClock::advance(GRACE);
        assert_eq!(inner.cause(), Some(CancelCause::Interrupted));
    }

    #[test]
    fn an_abort_passes_a_shield() {
        let (parent, node) = pair();
        parent.cancel(CancelCause::Aborted);
        assert_eq!(node.shielded(GRACE).cause(), Some(CancelCause::Aborted));
    }

    #[test]
    fn a_scope_until_a_signal_hears_only_what_comes_after_it() {
        let _serial = REQUEST_SERIAL.lock();
        clear_root_request();
        Ambient::Interrupt.raise();
        let scope = until_a_signal();
        assert_eq!(scope.cause(), None);
        Ambient::Interrupt.raise();
        assert_eq!(scope.cause(), Some(CancelCause::Interrupted));
        Ambient::Root(RootCause::Terminated).raise();
        assert_eq!(until_a_signal().cause(), Some(CancelCause::Terminated));
        clear_root_request();
    }

    #[test]
    fn a_signals_grace_runs_from_its_first_reading() {
        let _serial = REQUEST_SERIAL.lock();
        clear_root_request();
        let _clock = TestClock::enter(Instant::now());
        let shield = until_a_signal().shielded(GRACE);
        Ambient::Interrupt.raise();
        TestClock::advance(GRACE);
        assert_eq!(shield.cause(), None, "first read here");
        TestClock::advance(GRACE / 2);
        assert_eq!(shield.cause(), None);
        TestClock::advance(GRACE / 2);
        assert_eq!(shield.cause(), Some(CancelCause::Interrupted));
        clear_root_request();
    }

    /// Bounds the wait for what a forwarder is owed.
    const OWED: Duration = Duration::from_secs(5);

    fn deliver_to_forwarder(guard: &AmbientForward, causes: &[Ambient]) {
        for (id, listener) in LISTENERS.lock_ignore_poison().iter() {
            for cause in causes.iter().filter(|_| *id == guard.id) {
                listener.tx.send(*cause).unwrap();
            }
        }
    }

    fn wait_for_forwarder_unregistration(id: u64) {
        let gone = || {
            let listeners = LISTENERS.try_lock().ok()?;
            (listeners.iter().all(|(registered, _)| *registered != id)).then_some(())
        };
        crate::test_helper::eventually(OWED, gone)
            .expect("drop must unregister and release LISTENERS before the join");
    }

    /// The drop unregisters and lets the registry go first, so a callback may
    /// itself listen, then waits for the queued callbacks and their captures.
    #[test]
    fn dropping_an_ambient_forwarder_waits_for_its_blocked_callback() {
        let _serial = REQUEST_SERIAL.lock();
        let capture = Arc::new(());
        let captured = Arc::clone(&capture);
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let (heard_tx, heard) = std::sync::mpsc::channel();
        let guard = forward_ambient(move |ambient| {
            assert_eq!(Arc::strong_count(&captured), 2);
            if ambient == Ambient::Interrupt {
                entered_tx.send(()).unwrap();
                released.recv_timeout(OWED).unwrap();
                drop(forward_ambient(|_| {}).unwrap());
            }
            heard_tx.send(ambient).unwrap();
        })
        .unwrap();
        let causes = [Ambient::Interrupt, Ambient::Root(RootCause::Terminated)];
        deliver_to_forwarder(&guard, &causes);
        entered.recv_timeout(OWED).expect("the callback is entered");

        let id = guard.id;
        let dropper = std::thread::spawn(move || drop(guard));
        wait_for_forwarder_unregistration(id);
        std::thread::sleep(POLL_SLICE);
        assert!(!dropper.is_finished(), "the callback is still blocked");
        release.send(()).unwrap();
        dropper.join().unwrap();
        assert!(
            Arc::into_inner(capture).is_some(),
            "the capture is released"
        );
        assert_eq!(heard.try_iter().collect::<Vec<_>>(), causes);
    }

    #[test]
    fn dropping_a_panicked_ambient_forwarder_releases_its_capture_without_panicking() {
        let _serial = REQUEST_SERIAL.lock();
        let capture = Arc::new(());
        let captured = Arc::clone(&capture);
        let guard = forward_ambient(move |_| {
            assert_eq!(Arc::strong_count(&captured), 2);
            panic!("test callback panic");
        })
        .unwrap();
        deliver_to_forwarder(&guard, &[Ambient::Interrupt]);
        let dropped = std::thread::spawn(move || drop(guard)).join();
        assert!(dropped.is_ok(), "callback panic must not escape guard drop");
        assert!(Arc::into_inner(capture).is_some());
    }

    /// A forwarder hears the interrupts raised after it and none before, and a
    /// root request whenever it stands, being absolute.
    #[test]
    fn a_forwarder_hears_what_it_is_owed() {
        let _serial = REQUEST_SERIAL.lock();
        clear_root_request();
        let listen = || {
            let (tx, rx) = std::sync::mpsc::channel();
            let guard = forward_ambient(move |ambient| {
                let _ = tx.send(ambient);
            })
            .unwrap();
            (guard, rx)
        };
        let shutdown = Ambient::Root(RootCause::Terminated);

        Ambient::Interrupt.raise();
        let (_guard, heard) = listen();
        // Were the interrupt before it forwarded, two would come first.
        Ambient::Interrupt.raise();
        assert_eq!(heard.recv_timeout(OWED), Ok(Ambient::Interrupt));
        Ambient::Root(RootCause::Terminated).raise();
        assert_eq!(heard.recv_timeout(OWED), Ok(shutdown));

        let (late_guard, late) = listen();
        clear_root_request();
        drop(late_guard);
        assert_eq!(late.iter().collect::<Vec<_>>(), [shutdown]);
    }
}
