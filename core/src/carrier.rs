//! Transports for the [engine protocol](crate::protocol). [`IdentityTransport`]
//! calls the engine in process without encoding frames. [`SocketTransport`]
//! exchanges length-prefixed JSON frames with the engine process over a socket.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::error::Error;
use crate::fact::{ConnectionFailure, ConnectionFault, Probe, ProbeFailure, WorkerRow};
use crate::path::Base;
use crate::process::domain::RetainedCgroupRow;
use crate::process::{FirstFailure, Scope};
use crate::protocol::probe::{CompletionNames, Footprint, Grants, PathEntry};
use crate::protocol::{DispatchId, Fault, RecordedGrants, Report, Run};
use crate::shell::runtime::{SessionHost, SurfaceSink, no_enquiry_handler};
use crate::sync::LockExt as _;

mod identity;
mod socket;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod testkit;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

pub use identity::IdentityTransport;
#[cfg(unix)]
pub use socket::run_engine;
pub use socket::{Hearing, SocketTransport};

// ── Disconnect ─────────────────────────────────────────────────────────

/// Why a connection ended.
#[derive(Debug, Clone, PartialEq, Eq, Datum, thiserror::Error)]
pub enum Disconnect {
    /// The engine's `Attach` refusal, such as a version mismatch, unknown
    /// definition, or unreadable parent.
    #[error("the engine refused to attach: {}", .0.clone().into_error().plain())]
    Refused(Fault),
    /// The connection closed, fell silent, or broke the protocol.
    #[error("{}", lost(.0))]
    Lost(ConnectionFailure),
}

impl Disconnect {
    /// The connection's portable evidence.
    ///
    /// # Errors
    /// Returns the engine's diagnostic for an attach refusal.
    pub fn connection_failure(&self) -> Result<&ConnectionFailure, &Fault> {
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

fn lost(cause: &ConnectionFailure) -> String {
    match cause {
        ConnectionFailure::Closed(cause) => format!("the connection to the engine closed: {cause}"),
        ConnectionFailure::Silent(silence) => format!(
            "the engine fell silent for {}s and was declared dead",
            silence.as_secs()
        ),
        ConnectionFailure::Faulted(cause) => format!("the engine broke the protocol: {cause}"),
    }
}

/// Why a wait for the engine ended without what it was for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WaitError {
    /// The connection is over.
    #[error("{0}")]
    Disconnected(Disconnect),
    /// The connection stands, but nobody waits any more for an engine that has not answered for
    /// this long, be it silent or still busy.
    #[error("the engine has not answered for {}s", .0.as_secs())]
    GivenUp(Duration),
}

impl WaitError {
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
    Unanswered(WaitError),
}

/// How a dispatch failed to reach a [`Report`]: before any of it left, or after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchLoss {
    NotSent(WaitError),
    InFlight(WaitError),
}

impl DispatchLoss {
    pub fn into_disconnect(self) -> Disconnect {
        match self {
            Self::NotSent(why) | Self::InFlight(why) => why.into_disconnect(),
        }
    }
}

// ── The host ───────────────────────────────────────────────────────────

/// Names who hears a run's surfaced values, and answers its enquiries on the dispatching thread.
pub trait Host {
    /// Who hears what the run surfaces, as it happens and on whichever thread of it.
    fn listener(&self) -> SurfaceSink;

    /// Answer one enquiry, waiting no longer than `scope` lasts.
    ///
    /// # Errors
    /// Returns `Err` when this host cannot answer `req`.
    fn enquire(&mut self, req: FOValue, scope: &Scope) -> Result<FOValue, Error>;
}

/// The mute host: renders nothing, answers nothing.
impl Host for () {
    fn listener(&self) -> SurfaceSink {
        Arc::new(())
    }

    fn enquire(&mut self, _req: FOValue, _scope: &Scope) -> Result<FOValue, Error> {
        Err(no_enquiry_handler())
    }
}

// ── The front-end's state ─────────────────────────────────────────────

/// A connection's disconnect cause and session host.
#[derive(Default)]
pub struct ClientEndpoint {
    disconnected: Arc<FirstFailure<Disconnect>>,
    /// What session workers surface is dropped until a host is installed.
    session_host: Arc<Mutex<Option<Arc<dyn SessionHost>>>>,
}

// ── Transport trait ───────────────────────────────────────────────────

/// Front-end access to an engine session. Attach must succeed before running
/// dispatches or probes. Dropping the transport ends the session.
pub trait Transport: Send + Sync {
    /// This carrier's front-end state.
    fn endpoint(&self) -> &ClientEndpoint;

    /// Run a dispatch to its report, telling the listener of `host` every surface value ahead of it and asking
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
        within: &Scope,
    ) -> Result<Report, DispatchLoss>;

    /// Read session state synchronously. Call only at a run boundary. `within` stops the wait
    /// as it does a dispatch's.
    ///
    /// # Errors
    /// [`ProbeError::Rejected`] reports a probe failure, including a busy
    /// engine. An engine refusal at a valid protocol boundary is a protocol fault.
    /// [`ProbeError::Unanswered`] reports that no reading came.
    fn probe(&self, probe: &Probe, within: Option<&Scope>) -> Result<FOValue, ProbeError>;

    /// The first recorded disconnect cause, if any.
    fn disconnect_cause(&self) -> Option<Disconnect> {
        self.endpoint().disconnected.cause()
    }

    /// Disconnect and return the first recorded cause.
    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.endpoint().disconnected.latch(cause)
    }

    /// Install the host that workers deliver to and ask.
    fn set_session_host(&self, host: Arc<dyn SessionHost>) {
        *self.endpoint().session_host.lock_ignore_poison() = Some(host);
    }

    /// The engine's logical cwd, or `None` when it cannot travel as text: the
    /// same reading as a failed probe.
    ///
    /// # Errors
    /// [`ProbeError`]: a refusal or no answer; a malformed one disconnects.
    fn cwd(&self) -> Result<Option<PathBuf>, ProbeError> {
        read::<Option<String>>(self, &Probe::Cwd).map(|cwd| cwd.map(PathBuf::from))
    }

    /// The directory a `~` or `xdg:` stands for in the engine, as its
    /// evaluation reads it.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn base_dir(&self, base: Base) -> Result<Option<String>, ProbeError> {
        read(self, &Probe::BaseDir(base))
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

    /// The memory of the engine's process and of the programs beneath it.
    ///
    /// # Errors
    /// As [`Self::cwd`].
    fn footprint(&self) -> Result<Footprint, ProbeError> {
        read(self, &Probe::Footprint)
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

/// A transport whose probes `within` stops, where they name no scope of their own.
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
        within: &Scope,
    ) -> Result<Report, DispatchLoss> {
        self.transport.dispatch(id, run, host, within)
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
        ProbeError::Unanswered(WaitError::Disconnected(lost))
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
         the socket's drain loop would swallow the outer run's events. Did the handler mean to \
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

/// Dispatch `run` on `transport` under a new id.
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
    within: &Scope,
) -> Result<Report, DispatchLoss> {
    let _dispatching = Dispatching::enter(transport);
    transport.dispatch(mint_dispatch_id(), run, host, within)
}

/// Dispatches and probes use the same ID sequence so replies cannot collide.
fn mint_dispatch_id() -> DispatchId {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    DispatchId(NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}
