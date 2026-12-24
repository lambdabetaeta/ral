//! Transports for the [engine protocol](crate::protocol). [`IdentityTransport`]
//! calls the engine in process without encoding frames. [`WireTransport`]
//! exchanges length-prefixed JSON frames with the engine process over a socket.
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::engine::Scopes;
use crate::error::Error;
use crate::fact::{ConnectionFailure, ConnectionFault, Probe, ProbeFailure, WorkerRow};
use crate::process::domain::RetainedCgroupRow;
use crate::process::{Ambient, CancelCause, FirstFailure, RootCause, Scope, interrupt_epoch};
use crate::protocol::probe::{CompletionNames, Grants, PathEntry};
use crate::protocol::{Control, DispatchId, Frame, RecordedGrants, Report, Run, WireError};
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

use wire::line::{Line, small};

pub use identity::IdentityTransport;
pub use wire::WireTransport;
#[cfg(unix)]
pub use wire::run_engine;

// ── Disconnect ─────────────────────────────────────────────────────────

/// Why a connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disconnect {
    /// The engine's `Attach` refusal, such as a version mismatch, unknown
    /// definition, or unreadable parent.
    Refused(WireError),
    /// The connection closed, fell silent, or broke the protocol.
    Lost(ConnectionFailure),
}

variant!(Disconnect {
    Refused(WireError): "refused",
    Lost(ConnectionFailure): "lost",
});

impl Disconnect {
    /// The connection's portable evidence.
    ///
    /// # Errors
    /// Returns the engine's diagnostic for an attach refusal.
    pub fn connection_failure(&self) -> Result<&ConnectionFailure, &WireError> {
        match self {
            Self::Refused(why) => Err(why),
            Self::Lost(cause) => Ok(cause),
        }
    }

    /// Stable diagnostic code for front-ends and support reports.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Refused(_) => "engine-refused",
            Self::Lost(ConnectionFailure::Closed(_)) => "engine-closed",
            Self::Lost(ConnectionFailure::Silent(_)) => "engine-silent",
            Self::Lost(ConnectionFailure::Faulted(_)) => "engine-faulted",
        }
    }
}

impl std::fmt::Display for Disconnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => write!(
                f,
                "the engine refused to attach: {}",
                why.clone().into_error().plain()
            ),
            Self::Lost(ConnectionFailure::Closed(cause)) => write!(
                f,
                "the connection to the engine closed: {}",
                cause.describe()
            ),
            Self::Lost(ConnectionFailure::Silent(d)) => write!(
                f,
                "the engine fell silent for {}s and was declared dead",
                d.as_secs()
            ),
            Self::Lost(ConnectionFailure::Faulted(cause)) => {
                write!(f, "the engine broke the protocol: {}", cause.describe())
            }
        }
    }
}

/// Why a wait for the engine ended without what it was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// The connection is over.
    Disconnected(Disconnect),
    /// The connection stands, but nobody waits any more for an engine that has not answered for
    /// this long, be it silent or still busy.
    GivenUp(Duration),
}

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected(cause) => cause.fmt(f),
            Self::GivenUp(silence) => {
                write!(f, "the engine has not answered for {}s", silence.as_secs())
            }
        }
    }
}

impl Unanswered {
    /// For a caller that cannot do without the answer, such an engine is a lost one.
    pub fn into_disconnect(self) -> Disconnect {
        match self {
            Self::Disconnected(cause) => cause,
            Self::GivenUp(silence) => Disconnect::Lost(ConnectionFailure::Silent(silence)),
        }
    }
}

/// Why a probe has no reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// The engine refused or panicked while handling the probe, or the probe
    /// could not be encoded.
    Rejected {
        probe: Probe,
        cause: ProbeFailure,
    },
    Unanswered(Unanswered),
}

/// How a dispatch failed to reach a [`Report`]: before any of it left, or after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchLoss {
    NotSent(Unanswered),
    InFlight(Unanswered),
}

impl DispatchLoss {
    pub fn into_disconnect(self) -> Disconnect {
        match self {
            Self::NotSent(why) | Self::InFlight(why) => why.into_disconnect(),
        }
    }
}

// ── The host ───────────────────────────────────────────────────────────

/// Receives a run's surfaced values and answers its enquiries on the dispatching thread.
pub trait Host {
    fn surface(&mut self, val: &FOValue);

    /// Answer one enquiry.
    ///
    /// # Errors
    /// Returns `Err` when this host cannot answer `req`.
    fn enquire(&mut self, req: FOValue) -> Result<FOValue, Error>;
}

/// The mute host: renders nothing, answers nothing.
impl Host for () {
    fn surface(&mut self, _val: &FOValue) {}

    fn enquire(&mut self, _req: FOValue) -> Result<FOValue, Error> {
        Err(no_enquiry_handler())
    }
}

// ── The front-end's state ─────────────────────────────────────────────

/// A connection's front-end control sender, disconnect cause, and session sink.
pub struct ClientEndpoint {
    control: ControlSender,
    disconnected: Arc<FirstFailure<Disconnect>>,
    /// Settled workers' batches are dropped until a sink is installed.
    deferred_sink: Arc<Mutex<Option<Arc<dyn DeferredSink>>>>,
}

impl ClientEndpoint {
    /// The wire control route and the endpoint share the disconnect latch.
    fn new(control: ControlSender, disconnected: Arc<FirstFailure<Disconnect>>) -> Self {
        Self {
            control,
            disconnected,
            deferred_sink: Arc::default(),
        }
    }

    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.disconnected.latch(cause)
    }
}

// ── Transport trait ───────────────────────────────────────────────────

/// Front-end access to an engine session. Attach must succeed before running
/// dispatches or probes. Dropping the transport ends the session.
pub trait Transport: Send + Sync {
    /// This carrier's front-end state.
    fn endpoint(&self) -> &ClientEndpoint;

    /// Run a dispatch to its report, telling `host` every surface value ahead of it and asking
    /// it every enquiry. Call it through [`dispatch_to_report`]. `within` stops the run, and
    /// the wait for it: at once before it is sent, and then if the engine is silent, or takes too
    /// long to stop. The report is still due, and the next dispatch or probe waits for it.
    ///
    /// # Errors
    /// [`DispatchLoss::NotSent`] if the engine never had the run, [`DispatchLoss::InFlight`]
    /// if it may have.
    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        host: &mut dyn Host,
        within: Option<&Scope>,
    ) -> Result<Report, DispatchLoss>;

    /// Read session state synchronously. Call only at a run boundary. `within` stops the wait
    /// as it does a dispatch's.
    ///
    /// # Errors
    /// [`ProbeError::Rejected`] reports a probe failure, including a busy
    /// engine. An engine refusal at a valid wire boundary is a protocol fault.
    /// [`ProbeError::Unanswered`] reports that no reading came.
    fn probe(&self, probe: &Probe, within: Option<&Scope>) -> Result<FOValue, ProbeError>;

    /// The out-of-band control sender: writable while a dispatch is in
    /// flight.
    fn control(&self) -> &ControlSender {
        &self.endpoint().control
    }

    /// The first recorded disconnect cause, if any.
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
    /// [`ProbeError`]: a refusal or no answer; a malformed one disconnects.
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

    /// Read a variable from the engine's overlay, then its process environment.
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

/// A transport whose every wait `within` stops.
pub struct Stoppable<'a> {
    pub transport: &'a dyn Transport,
    pub within: &'a Scope,
}

impl Transport for Stoppable<'_> {
    fn endpoint(&self) -> &ClientEndpoint {
        self.transport.endpoint()
    }

    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        host: &mut dyn Host,
        within: Option<&Scope>,
    ) -> Result<Report, DispatchLoss> {
        (self.transport).dispatch(id, run, host, within.or(Some(self.within)))
    }

    fn probe(&self, probe: &Probe, within: Option<&Scope>) -> Result<FOValue, ProbeError> {
        self.transport.probe(probe, within.or(Some(self.within)))
    }

    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.transport.disconnect(cause)
    }
}

/// Ask `probe` of `t`, and decode its answer as a `T`; an answer outside that
/// shape disconnects `t`.
pub(crate) fn read<T: Datum>(
    t: &(impl Transport + ?Sized),
    probe: &Probe,
) -> Result<T, ProbeError> {
    let answer = t.probe(probe, None)?;
    T::decode(&answer).map_err(|cause| {
        let fault = ConnectionFault::ProbeAnswer {
            probe: probe.clone(),
            cause,
        };
        let lost = t.disconnect(Disconnect::Lost(ConnectionFailure::Faulted(fault)));
        ProbeError::Unanswered(Unanswered::Disconnected(lost))
    })
}

// ── Dispatch loop ─────────────────────────────────────────────────────

thread_local! {
    /// The transports this thread is dispatching on, innermost last.
    static DISPATCHING: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A [`Stoppable`] has the key of the transport that it stops.
fn key(transport: &(impl Transport + ?Sized)) -> usize {
    std::ptr::from_ref(transport.endpoint()).addr()
}

/// A host callback runs on the dispatching thread and must not re-enter its transport.
pub(crate) fn forbid_reentry(transport: &(impl Transport + ?Sized)) {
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

/// Dispatch `run` on `transport` under a new id, at which this front-end's interrupts are aimed.
///
/// # Errors
/// As [`Transport::dispatch`].
///
/// # Panics
/// If a `Host` handler re-enters `transport` during this dispatch.
pub fn dispatch_to_report(
    transport: &dyn Transport,
    run: Run,
    host: &mut dyn Host,
    within: Option<&Scope>,
) -> Result<Report, DispatchLoss> {
    let _dispatching = Dispatching::enter(transport);
    let id = mint_dispatch_id();
    let _aimed = transport.control().aim(id);
    transport.dispatch(id, run, host, within)
}

/// Dispatches and probes use the same ID sequence so replies cannot collide.
fn mint_dispatch_id() -> DispatchId {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    DispatchId(NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

// ── Control ───────────────────────────────────────────────────────────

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
    /// A stale sender is a no-op.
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

    /// Forward this process's signals to the session until the guard drops.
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
            ControlRoute::Wire(line) => {
                if let Some(line) = line.upgrade() {
                    line.send(small(Frame::Control(control)));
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
