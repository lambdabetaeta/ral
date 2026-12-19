//! The carriers of the engine protocol: the two interpretations of the frame
//! algebra ([`crate::protocol`]) a front-end drives an [`Engine`](crate::engine::Engine)
//! through, and the laws they share.
//!
//! [`IdentityTransport`] calls the engine in one address space: frames move,
//! never encode. [`WireTransport`] encodes the same frames as length-prefixed
//! JSON over a socket, answered by the engine process in `wire/serve.rs`. Both
//! use [`ClientEndpoint`] to receive events and record disconnects.
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::engine::Scopes;
use crate::error::Error;
use crate::fact::{
    ConnectionClosed, ConnectionFailure, ConnectionFault, ConnectionOperation, Probe, ProbeFailure,
    WorkerRow,
};
use crate::process::domain::RetainedCgroupRow;
use crate::process::{
    Ambient, CancelCause, FirstFailure, POLL_SLICE, RootCause, Scope, interrupt_epoch,
};
use crate::protocol::channel::{WireChannel, WriteError, write_or_disconnect};
use crate::protocol::probe::{CompletionNames, Grants, PathEntry};
use crate::protocol::{
    Control, DispatchId, EnquiryId, Event, Frame, RecordedGrants, Report, Run, WireError,
};
use crate::shell::runtime::{DeferredSink, no_enquiry_handler};
use crate::sync::LockExt as _;
use crate::variant;

mod identity;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod testkit;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
mod wire;

pub use identity::IdentityTransport;
pub use wire::WireTransport;
#[cfg(unix)]
pub use wire::run_engine;

// ── Disconnect ─────────────────────────────────────────────────────────

/// Why no further frame will cross the protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disconnect {
    /// The engine refused `Attach`, in its own words: a protocol version
    /// mismatch, an unknown definition, or a parent it could not read.
    Refused(WireError),
    /// The stream closed or a frame failed to cross.
    Closed(ConnectionClosed),
    /// Nothing arrived for the liveness deadline — a virtual socket whose far
    /// end died without an EOF.
    Silent(Duration),
    /// The engine answered outside the protocol — a refused boundary-time
    /// probe, say — so nothing it says can be trusted further.
    Faulted(ConnectionFault),
}

variant!(Disconnect {
    Refused(WireError): "refused",
    Closed(ConnectionClosed): "closed",
    Silent(Duration): "silent",
    Faulted(ConnectionFault): "faulted",
});

impl Disconnect {
    /// The connection's portable evidence.
    ///
    /// # Errors
    /// An attach refusal's own words, which no connection fact carries.
    pub fn connection_failure(&self) -> Result<ConnectionFailure, &WireError> {
        match self {
            Self::Refused(why) => Err(why),
            Self::Closed(cause) => Ok(ConnectionFailure::Closed(cause.clone())),
            Self::Silent(duration) => Ok(ConnectionFailure::Silent(*duration)),
            Self::Faulted(cause) => Ok(ConnectionFailure::Faulted(cause.clone())),
        }
    }

    /// Stable diagnostic code for front-ends and support reports.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Refused(_) => "engine-refused",
            Self::Closed(_) => "engine-closed",
            Self::Silent(_) => "engine-silent",
            Self::Faulted(_) => "engine-faulted",
        }
    }
}

impl std::fmt::Display for Disconnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => write!(
                f,
                "the engine refused to attach: {}",
                why.to_error().plain()
            ),
            Self::Closed(cause) => write!(
                f,
                "the connection to the engine closed: {}",
                cause.describe()
            ),
            Self::Silent(d) => write!(
                f,
                "the engine fell silent for {}s and was declared dead",
                d.as_secs()
            ),
            Self::Faulted(cause) => {
                write!(f, "the engine broke the protocol: {}", cause.describe())
            }
        }
    }
}

/// Why a probe has no reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// The probe was refused, and why: by the engine, its rendezvous held by
    /// an in-flight run or its reading panicked, or before it was sent, by
    /// the frame fuse.
    Rejected { probe: Probe, cause: ProbeFailure },
    /// No answer will ever come.
    Disconnected(Disconnect),
}

/// How a dispatch failed to reach a [`Report`]: refused before any frame left,
/// or lost after crossing began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchLoss {
    NotSent(Disconnect),
    InFlight(Disconnect),
}

impl DispatchLoss {
    pub fn into_disconnect(self) -> Disconnect {
        match self {
            Self::NotSent(cause) | Self::InFlight(cause) => cause,
        }
    }
}

// ── The host ───────────────────────────────────────────────────────────

/// Receives a run's surfaced values and answers its enquiries.
pub trait Host: Send + Sync {
    fn surface(&self, val: &FOValue);

    /// Answer one enquiry.
    ///
    /// # Errors
    /// Returns `Err` when this host cannot answer `req`.
    fn enquire(&self, req: FOValue) -> Result<FOValue, Error>;
}

/// The mute host: renders nothing, answers nothing.
impl Host for () {
    fn surface(&self, _val: &FOValue) {}

    fn enquire(&self, _req: FOValue) -> Result<FOValue, Error> {
        Err(no_enquiry_handler())
    }
}

// ── The front-end's state ─────────────────────────────────────────────

/// What both carriers hold of the front-end's side of one connection: its
/// control sender, the events it drains, the cause that ended it, and the
/// session sink.
pub struct ClientEndpoint {
    control: ControlSender,
    events: Arc<EventReceiver>,
    disconnected: Arc<FirstFailure<Disconnect>>,
    /// Settled workers' batches are dropped until a sink is installed.
    deferred_sink: Arc<Mutex<Option<Arc<dyn DeferredSink>>>>,
}

impl ClientEndpoint {
    /// The wire control route and the endpoint share the disconnect latch.
    fn new(
        control: ControlSender,
        events: EventReceiver,
        disconnected: Arc<FirstFailure<Disconnect>>,
    ) -> Self {
        Self {
            control,
            events: Arc::new(events),
            disconnected,
            deferred_sink: Arc::default(),
        }
    }

    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.disconnected.latch(cause)
    }
}

// ── Transport trait ───────────────────────────────────────────────────

/// The front-end side of the engine protocol. Construction is attach: a
/// transport in hand is one its engine accepted.
///
/// A carrier supplies its [`ClientEndpoint`] and the two verbs that differ in
/// carriage; everything the front-end does with them is provided.
///
/// A session ends when its transport drops.
pub trait Transport: Send + Sync {
    /// This carrier's front-end state.
    fn endpoint(&self) -> &ClientEndpoint;

    /// Run a dispatch synchronously. The `Report` arrives as the final `Event`,
    /// after any `Surface` events, which may be drained concurrently. `host`
    /// is the host's side of this run; see [`dispatch_to_report`] for how each
    /// transport uses it. `within` parents the identity run's scope; the wire
    /// dispatch loop carries its cancellation as controls.
    ///
    /// # Errors
    /// [`DispatchLoss::NotSent`] if the dispatch was refused before writing;
    /// [`DispatchLoss::InFlight`] if writing failed after it began.
    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        host: &Arc<dyn Host>,
        within: Option<&Scope>,
    ) -> Result<(), DispatchLoss>;

    /// Read session state at a run boundary, synchronously. The typed methods
    /// below are the way to ask.
    ///
    /// # Errors
    /// [`ProbeError::Rejected`] is a program error on the caller's side:
    /// `probe` is legal only at a run boundary, so a caller that could see it
    /// has already broken that rule. A wire caller cannot extend that trust
    /// to the far side, and treats a `Rejected` there as the protocol fault
    /// it would then be. [`ProbeError::Disconnected`] reports loss of the connection.
    fn probe(&self, probe: &Probe) -> Result<FOValue, ProbeError>;

    /// Answer one enquiry the engine raised on `Event::Enquiry`. A no-op under
    /// the identity transport, which calls the enquiry handler directly.
    fn answer(&self, _eid: EnquiryId, _answer: Result<FOValue, Error>) {}

    /// The out-of-band control sender: writable while a dispatch is in
    /// flight.
    fn control(&self) -> &ControlSender {
        &self.endpoint().control
    }

    /// The event stream the front-end drains.
    fn events(&self) -> &EventReceiver {
        &self.endpoint().events
    }

    /// Why no further frame will cross the protocol, if that has happened: a
    /// write error, a read EOF, a refused `Attach`, or a silence deadline.
    fn disconnect_cause(&self) -> Option<Disconnect> {
        self.endpoint().disconnected.cause()
    }

    /// Disconnect and return the first recorded cause.
    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.endpoint().disconnect(cause)
    }

    /// Install the session sink a `Frame::Session` batch is delivered to.
    fn set_deferred_sink(&self, sink: Arc<dyn DeferredSink>) {
        *self.endpoint().deferred_sink.lock_ignore_poison() = Some(sink);
    }

    /// The engine's logical cwd, or `None` when it cannot travel as text: the
    /// same reading as a failed probe.
    ///
    /// # Errors
    /// [`ProbeError`]: a refusal or a disconnect, including for a malformed answer.
    fn cwd(&self) -> Result<Option<PathBuf>, ProbeError> {
        read::<Option<String>>(self, &Probe::Cwd).map(|cwd| cwd.map(PathBuf::from))
    }

    /// The engine's `HOME`, through its own env overlay.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn home(&self) -> Result<Option<PathBuf>, ProbeError> {
        read::<Option<String>>(self, &Probe::Home).map(|home| home.map(PathBuf::from))
    }

    /// One variable of the engine's environment: its overlay over its own
    /// process env, which across a wire is not this process's.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn env_var(&self, name: &str) -> Result<Option<String>, ProbeError> {
        read(self, &Probe::EnvVar(name.to_string()))
    }

    /// The engine session's grant stack as data: what every run's ceiling is
    /// pushed onto, so a forked child's carries its parent's authority and its
    /// own layer.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn grants(&self) -> Result<Grants, ProbeError> {
        read(self, &Probe::Grants)
    }

    /// The narrowings recorded above this session's launch ceiling.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn recorded_grants(&self) -> Result<RecordedGrants, ProbeError> {
        read(self, &Probe::RecordedGrants)
    }

    /// Every builtin the engine's shell resolves, internals included.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn builtin_names(&self) -> Result<Vec<String>, ProbeError> {
        read(self, &Probe::BuiltinNames)
    }

    /// The recursive byte size of `path`, the engine's own spelling, in its
    /// own filesystem, resolved against its cwd.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn path_bytes(&self, path: &str) -> Result<u64, ProbeError> {
        read(self, &Probe::PathBytes(path.to_owned()))
    }

    /// How many bindings the session holds.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn binding_count(&self) -> Result<u64, ProbeError> {
        read(self, &Probe::BindingCount)
    }

    /// How many bindings the lease ledger governs.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn leased_binding_count(&self) -> Result<u64, ProbeError> {
        read(self, &Probe::LeasedBindingCount)
    }

    /// The shallow byte estimate of the session's largest binding.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn largest_binding_bytes(&self) -> Result<u64, ProbeError> {
        read(self, &Probe::LargestBindingBytes)
    }

    /// The engine's worker table.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn workers(&self) -> Result<Vec<WorkerRow>, ProbeError> {
        read(self, &Probe::Workers)
    }

    /// The exit status of the session scope's cancel cause, if any.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn session_ended(&self) -> Result<Option<u8>, ProbeError> {
        read(self, &Probe::SessionEnded)
    }

    /// The binding and handler names in scope, sorted.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn completion_names(&self) -> Result<CompletionNames, ProbeError> {
        read(self, &Probe::CompletionNames)
    }

    /// The guest session's adopted commands still running, by `pids.current`:
    /// none outside a guest engine.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn retained_cgroups(&self) -> Result<Vec<RetainedCgroupRow>, ProbeError> {
        read(self, &Probe::RetainedCgroups)
    }

    /// The entries of `dir`, the engine's own spelling, in its own
    /// filesystem, resolved against its cwd.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn path_entries(&self, dir: &str) -> Result<Vec<PathEntry>, ProbeError> {
        read(self, &Probe::PathEntries(dir.to_owned()))
    }
}

/// Ask `probe` of `t`, and decode its answer as a `T`; an answer outside that
/// shape disconnects `t`.
pub(crate) fn read<T: Datum>(
    t: &(impl Transport + ?Sized),
    probe: &Probe,
) -> Result<T, ProbeError> {
    let answer = t.probe(probe)?;
    T::decode(&answer).map_err(|cause| {
        ProbeError::Disconnected(
            t.disconnect(Disconnect::Faulted(ConnectionFault::ProbeAnswer {
                probe: probe.clone(),
                cause,
            })),
        )
    })
}

// ── Dispatch loop ─────────────────────────────────────────────────────

thread_local! {
    /// The transports this thread is dispatching on, innermost last.
    static DISPATCHING: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn key<T: ?Sized>(transport: &T) -> usize {
    std::ptr::from_ref(transport).cast::<()>().addr()
}

/// Panic, didactically, if this thread is inside a dispatch on `transport`: a
/// `Host` handler runs on the dispatching thread, inside that very dispatch.
pub(crate) fn forbid_reentry<T: ?Sized>(transport: &T) {
    let key = key(transport);
    assert!(
        !DISPATCHING.with_borrow(|within| within.contains(&key)),
        "reentrant session access: a Host handler runs inside the dispatch that called it, on \
         the dispatching thread, so it must not dispatch, probe, or take the session of that \
         same transport: the identity transport would deadlock on its own session lock, and \
         the wire's drain loop would swallow the outer run's events. Did the handler mean to \
         answer from state it captured instead?"
    );
}

/// This thread's claim on a transport for one [`dispatch_to_report`].
struct Dispatching;

impl Dispatching {
    fn enter(transport: &dyn Transport) -> Self {
        forbid_reentry(transport);
        DISPATCHING.with_borrow_mut(|within| within.push(key(transport)));
        Self
    }
}

impl Drop for Dispatching {
    fn drop(&mut self) {
        DISPATCHING.with_borrow_mut(Vec::pop);
    }
}

/// Mint a dispatch id, send `run` down `transport`, and drain events to the
/// run's terminal [`Report`](Event::Report).
///
/// The identity transport calls `host` from `dispatch`; the wire transport
/// delivers enquiries here to be answered via [`Transport::answer`]. Late
/// events from a cancelled predecessor carry a different dispatch id.
///
/// # Errors
/// [`DispatchLoss::NotSent`] before writing the dispatch, or
/// [`DispatchLoss::InFlight`] if writing or draining disconnects.
///
/// # Panics
/// If a `Host` handler re-enters `transport` during this dispatch.
#[allow(
    clippy::needless_pass_by_value,
    reason = "an owned Arc mirrors Transport::dispatch's own host handoff; the body only ever borrows it"
)]
pub fn dispatch_to_report(
    transport: &dyn Transport,
    run: Run,
    host: Arc<dyn Host>,
    within: Option<&Scope>,
) -> Result<Report, DispatchLoss> {
    let _dispatching = Dispatching::enter(transport);
    if let Some(cause) = transport.disconnect_cause() {
        return Err(DispatchLoss::NotSent(cause));
    }
    let id = mint_dispatch_id();
    let _aimed = transport.control().aim(id);

    let mut struck = None;
    let mut strike = || {
        if let Some(cause) = within.and_then(Scope::cause)
            && Some(cause) > struck
        {
            transport.control().strike(id, cause);
            struck = Some(cause);
        }
    };
    // A strike can precede its dispatch: the engine opens it born cancelled.
    strike();
    transport.dispatch(id, run, &host, within)?;

    loop {
        let received = match within {
            None => transport
                .events()
                .recv()
                .ok_or(mpsc::RecvTimeoutError::Disconnected),
            Some(_) => transport.events().recv_timeout(POLL_SLICE),
        };
        let outcome = match received {
            Ok((did, _)) if did != id => None,
            Ok((_, Event::Surface(val))) => {
                host.surface(&val);
                None
            }
            Ok((_, Event::Enquiry { id: eid, request })) => {
                let answer = host.enquire(request);
                transport.answer(eid, answer);
                None
            }
            Ok((_, Event::Reading(_))) => Some(Err(DispatchLoss::InFlight(
                transport.disconnect(Disconnect::Faulted(ConnectionFault::ReadingForDispatch)),
            ))),
            Ok((_, Event::Report(report))) => Some(Ok(report)),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(DispatchLoss::InFlight(
                transport
                    .disconnect_cause()
                    .expect(READER_RECORDS_DISCONNECT),
            ))),
        };
        if let Some(outcome) = outcome {
            return outcome;
        }
        strike();
    }
}

const READER_RECORDS_DISCONNECT: &str =
    "the reader records its disconnect cause before closing the event stream";

/// Dispatches and probes share this mint: both are answered by an [`Event`]
/// under a [`DispatchId`], so two counters would let a probe's reading be
/// mistaken for a dispatch's.
fn mint_dispatch_id() -> DispatchId {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    DispatchId(NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

// ── Senders and receivers ─────────────────────────────────────────────

/// The wire connection's front-end writer and disconnect latch.
/// The transport owns it; other holders are weak.
struct Line {
    channel: Mutex<WireChannel>,
    /// Never locked, so a shutdown never parks behind a stalled write.
    shutdown: WireChannel,
    disconnected: Arc<FirstFailure<Disconnect>>,
}

impl Line {
    fn write(&self, frame: Frame) -> Result<(), WriteError> {
        write_or_disconnect(&self.channel, frame, |e| {
            self.disconnected
                .latch(Disconnect::Closed(ConnectionClosed::Io {
                    operation: ConnectionOperation::Write,
                    cause: crate::io::failure(e),
                }));
        })
    }

    /// Latch `cause`, first cause winning, and shut the socket down: the
    /// engine reads EOF and the reader wakes.
    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        let standing = self.disconnected.latch(cause);
        self.shutdown.shutdown();
        standing
    }
}

/// The out-of-band control sender: [`Control`]'s verbs, meaning the same under
/// either carrier. A wire sender holds its line weakly: it never keeps a
/// connection open.
#[derive(Clone)]
pub struct ControlSender {
    route: ControlRoute,
    /// The dispatch this front-end has in flight, and the
    /// [`interrupt_epoch`] it was sent at.
    in_flight: Arc<Mutex<Option<(DispatchId, u64)>>>,
}

/// How a [`ControlSender`] delivers a [`Control`].
#[derive(Clone)]
enum ControlRoute {
    /// In-process: straight onto the engine's own scopes.
    Identity(Arc<Scopes>),
    /// Weak: a sender holds no connection, and one whose line is gone has
    /// nothing left to stop.
    Wire(Weak<Line>),
}

impl ControlSender {
    fn new(route: ControlRoute) -> Self {
        Self {
            route,
            in_flight: Arc::default(),
        }
    }

    /// Unwind the dispatch this front-end has in flight; none in flight,
    /// nothing happens.
    pub fn interrupt(&self) {
        if let Some((id, _)) = self.in_flight() {
            self.strike(id, CancelCause::Interrupted);
        }
    }

    /// Unwind dispatch `id`, even one the engine has not yet seen.
    pub fn cancel(&self, id: DispatchId) {
        self.strike(id, CancelCause::Cancelled);
    }

    fn strike(&self, id: DispatchId, cause: CancelCause) {
        self.send(Control::Strike {
            dispatch: id,
            cause,
        });
    }

    /// End every run and every worker of the session, for good, with `cause`.
    pub fn end(&self, cause: RootCause) {
        self.send(Control::End(cause));
    }

    /// Deliver one ambient cause to this session. Forwarding lags the key, so
    /// an interrupt reaches the dispatch in flight only if raised after it was
    /// sent: a Ctrl-C at an idle prompt must not unwind the next line.
    pub fn hear(&self, ambient: Ambient) {
        match ambient {
            Ambient::Interrupt => {
                if let Some((id, sent)) = self.in_flight()
                    && interrupt_epoch() > sent
                {
                    self.strike(id, CancelCause::Interrupted);
                }
            }
            Ambient::Root(cause) => self.end(cause),
        }
    }

    /// Hear this process's signals as this session's `Control` until the
    /// guard drops: no engine folds them itself.
    pub fn forward_signals(&self) -> crate::process::AmbientForward {
        let sender = self.clone();
        crate::process::forward_ambient(move |ambient| sender.hear(ambient))
    }

    /// Aim this front-end's interrupts at `id` until the guard drops.
    fn aim(&self, id: DispatchId) -> Aimed<'_> {
        // Sampled under the lock: a later raise is seen by `hear` after it.
        let mut in_flight = self.in_flight.lock_ignore_poison();
        *in_flight = Some((id, interrupt_epoch()));
        drop(in_flight);
        Aimed(self)
    }

    fn in_flight(&self) -> Option<(DispatchId, u64)> {
        *self.in_flight.lock_ignore_poison()
    }

    fn send(&self, control: Control) {
        match &self.route {
            ControlRoute::Identity(scopes) => scopes.apply(control),
            // A control frame that cannot be written is as fatal as a dispatch
            // that cannot: the peer is gone, and waiting on the reader's
            // eventual EOF to say so leaves a cancel silently lost meanwhile.
            ControlRoute::Wire(line) => {
                if let Some(line) = line.upgrade()
                    && let Err(WriteError::Unencodable(e)) = line.write(Frame::Control(control))
                {
                    unreachable!("a control frame is a few bytes: {}", e.describe());
                }
            }
        }
    }
}

/// [`ControlSender::aim`]'s claim, lifted when the dispatch settles.
struct Aimed<'a>(&'a ControlSender);

impl Drop for Aimed<'_> {
    fn drop(&mut self) {
        *self.0.in_flight.lock_ignore_poison() = None;
    }
}

/// The front-end drains this while a dispatch is outstanding; `Surface` events
/// are ordered before the `Report`.
///
/// Callers serialize drains. The identity enquiry handler drains synchronously
/// inside [`Transport::dispatch`], before [`dispatch_to_report`] starts receiving.
pub struct EventReceiver {
    rx: std::sync::Mutex<mpsc::Receiver<(DispatchId, Event)>>,
    /// Events passed over by a selective drain, kept in arrival order.
    stash: std::sync::Mutex<std::collections::VecDeque<(DispatchId, Event)>>,
}

impl EventReceiver {
    fn new(rx: mpsc::Receiver<(DispatchId, Event)>) -> Self {
        Self {
            rx: std::sync::Mutex::new(rx),
            stash: std::sync::Mutex::new(std::collections::VecDeque::new()),
        }
    }

    pub fn recv(&self) -> Option<(DispatchId, Event)> {
        let stashed = self.stash.lock_ignore_poison().pop_front();
        if let Some(item) = stashed {
            return Some(item);
        }
        self.rx.lock_ignore_poison().recv().ok()
    }

    /// The stash first, then a timed receive from the channel.
    ///
    /// # Errors
    /// The channel timed out or disconnected.
    pub fn recv_timeout(
        &self,
        duration: Duration,
    ) -> Result<(DispatchId, Event), mpsc::RecvTimeoutError> {
        let stashed = self.stash.lock_ignore_poison().pop_front();
        if let Some(item) = stashed {
            return Ok(item);
        }
        self.rx.lock_ignore_poison().recv_timeout(duration)
    }

    /// Non-blocking on the channel: the stash first, then one
    /// `mpsc::Receiver::try_recv`. `None` when both are empty right now.
    ///
    /// This is non-blocking only with respect to the channel, not the lock:
    /// [`Self::recv`] holds the same `rx` mutex across its own blocking
    /// receive; callers must still serialize drains.
    pub(crate) fn try_recv(&self) -> Option<(DispatchId, Event)> {
        let stashed = self.stash.lock_ignore_poison().pop_front();
        if let Some(item) = stashed {
            return Some(item);
        }
        self.rx.lock_ignore_poison().try_recv().ok()
    }
}
