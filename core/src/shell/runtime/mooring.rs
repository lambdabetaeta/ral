//! Run-invariant host interfaces, scope node and terminal access.

use super::{Error, Value};
use crate::data::FOValue;
use crate::fact::{StateFailure, Surfaced};
use crate::process::{DEFAULT_CLEANUP_GRACE, Scope, ScopeNode, SessionScope, TerminalAccess};
use crate::protocol::TitlePolicy;
use std::sync::Arc;
use std::time::Duration;

/// A sink for first-order host events. Loose workers use a bounded buffer for
/// deferred delivery at completion.
pub trait EventSink: Send + Sync {
    /// `scope` is the one whose stop ends a wait to show `ev`.
    fn emit(&self, ev: Surfaced, scope: &Scope);
}

/// The no-op surface, for a caller with no rail to speak into; an absent
/// sink (`None`) behaves identically.
impl EventSink for () {
    fn emit(&self, _ev: Surfaced, _scope: &Scope) {}
}

/// Shared handle to the run-local structured-event sink.
///
/// Cloning this handle does not extend the lifetime of the run.
pub type SurfaceSink = Arc<dyn EventSink>;

/// A run without an enquiry handler cannot ask the host.
pub fn no_enquiry_handler() -> Error {
    Error::new(StateFailure::NoEnquiryHandler)
}

/// Answers a run on its thread, polling the asker's scope as it waits. Whoever is stopped may
/// give any error.
pub type EnquiryHandler<'a> = dyn Fn(FOValue, &Scope) -> Result<FOValue, Error> + 'a;

/// What of the host outlives a run. It must not reach the transport that it serves.
///
/// Where absent, a worker's surface is dropped.
pub trait SessionHost: Send + Sync {
    /// Deliver what a worker surfaces, as it happens: its effects, its watched
    /// lines and at last its end. A wait here ends with `scope`, the worker's.
    ///
    /// # Errors
    /// A line's write failed; a broken pipe says its reader has gone.
    fn deliver(&self, scope: &Scope, batch: Vec<Surfaced>) -> std::io::Result<()>;

    /// As [`EnquiryHandler`], for a worker or a stage, on its thread.
    ///
    /// # Errors
    /// The host cannot answer.
    fn enquire(&self, _req: FOValue, _scope: &Scope) -> Result<FOValue, Error> {
        Err(no_enquiry_handler())
    }
}

/// Fixed run interfaces, owner scope and terminal authority. A call borrows
/// this alongside `&mut Shell`; the current cancellation scope can vary
/// independently of `home` during evaluation.
#[derive(Clone)]
pub struct Mooring<'a> {
    /// `None` outside a host, which makes [`Self::surface`] the identity.
    pub(crate) surface: Option<SurfaceSink>,
    pub(crate) session: Option<Arc<dyn SessionHost>>,
    /// A child thread cannot send enquiries on the foreground run's channel.
    pub(crate) enquiry: Option<&'a EnquiryHandler<'a>>,
    /// The run, worker or stage's owner scope. Terminal cancellation targets
    /// this node. Frame-local polls use `Shell::scope`, which starts here.
    pub home: ScopeNode,
    /// What a `guard` cleanup gets, from the strike, before the stop ends
    /// it: the run's [`Run::cleanup_grace`](crate::protocol::Run::cleanup_grace),
    /// [`DEFAULT_CLEANUP_GRACE`] when adrift; a child thread inherits it.
    pub(crate) cleanup_grace: Duration,
    /// Admission cap enforced at the spawn, counting live (`running` or
    /// `stopping`) workers and reserved seats; settled ones lingering under
    /// retention never block a birth.
    pub(crate) worker_cap: Option<usize>,
    pub(crate) worker_title: TitlePolicy,
    pub(crate) terminal_access: TerminalAccess,
}

/// The part of a mooring that can cross to a worker or stage thread.
pub(crate) struct ThreadMooring {
    pub(crate) surface: Option<SurfaceSink>,
    pub(crate) session: Option<Arc<dyn SessionHost>>,
    pub(crate) home: ScopeNode,
    pub(crate) cleanup_grace: Duration,
    pub(crate) worker_cap: Option<usize>,
    pub(crate) worker_title: TitlePolicy,
}

impl ThreadMooring {
    pub(crate) fn into_mooring(self) -> Mooring<'static> {
        Mooring {
            surface: self.surface,
            session: self.session,
            enquiry: None,
            home: self.home,
            cleanup_grace: self.cleanup_grace,
            worker_cap: self.worker_cap,
            worker_title: self.worker_title,
            terminal_access: TerminalAccess::Denied,
        }
    }
}

impl Mooring<'_> {
    /// Child threads inherit the session host and worker policy, but cannot
    /// use the run's enquiry handler or borrow the terminal.
    pub(crate) fn for_thread(
        &self,
        node: ScopeNode,
        surface: Option<SurfaceSink>,
    ) -> ThreadMooring {
        ThreadMooring {
            surface,
            session: self.session.clone(),
            home: node,
            cleanup_grace: self.cleanup_grace,
            worker_cap: self.worker_cap,
            worker_title: self.worker_title,
        }
    }

    /// For calls outside a run: a fresh scope, default cleanup grace, no host
    /// interfaces and denied terminal access.
    pub fn adrift() -> Mooring<'static> {
        Mooring {
            surface: None,
            session: None,
            enquiry: None,
            home: SessionScope::default().child(),
            cleanup_grace: DEFAULT_CLEANUP_GRACE,
            worker_cap: None,
            worker_title: TitlePolicy::Optional,
            terminal_access: TerminalAccess::Denied,
        }
    }

    /// Whether this run can ask the host.
    pub fn has_enquiry(&self) -> bool {
        self.enquiry.is_some() || self.session.is_some()
    }

    /// Whether anything is on the other end — what lets a caller skip building
    /// an observation nobody would receive.
    pub(crate) fn has_surface(&self) -> bool {
        self.surface.is_some()
    }

    /// Emit a script's value, replacing closures and handles with opaque
    /// placeholders. A missing sink makes emission a no-op.
    pub fn surface(&self, ev: &Value) {
        self.surface_data(Surfaced::Script(FOValue::scrubbed(ev)));
    }

    /// Emit an event, if a sink is installed.
    pub fn surface_data(&self, ev: Surfaced) {
        if let Some(sink) = self.surface.as_ref() {
            sink.emit(ev, &self.home);
        }
    }

    /// Whether this run may use the terminal, if its session has one.
    pub fn may_use_terminal(&self) -> bool {
        self.terminal_access == TerminalAccess::Leased
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Opaque;

    /// A handle reaches the sink as a placeholder, and does not sink its event.
    #[test]
    fn surface_scrubs_a_handle_instead_of_dropping() {
        struct Recorder(std::sync::mpsc::Sender<Surfaced>);
        impl EventSink for Recorder {
            fn emit(&self, event: Surfaced, _: &Scope) {
                self.0.send(event).unwrap();
            }
        }
        let (tx, emitted) = std::sync::mpsc::channel();
        let mooring = Mooring {
            surface: Some(Arc::new(Recorder(tx))),
            ..Mooring::adrift()
        };
        mooring.surface(&Value::list(vec![crate::shell::concurrency::idle_handle()]));
        let items = vec![Opaque::Handle.placeholder()].into();
        assert_eq!(
            emitted.try_iter().collect::<Vec<_>>(),
            [Surfaced::Script(FOValue::List { items })]
        );
    }
}
