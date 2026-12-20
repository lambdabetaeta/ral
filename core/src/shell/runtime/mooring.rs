//! Run-invariant host interfaces, scope node and terminal access.

use super::flow::Settled;
use super::{Error, Value};
use crate::fact::{Reason, StateFailure};
use crate::process::{DEFAULT_CLEANUP_GRACE, ScopeNode, SessionScope, TerminalAccess};
use crate::protocol::TitlePolicy;
use std::sync::Arc;
use std::time::Duration;

/// A sink for first-order host events. Loose workers use a bounded buffer for
/// deferred delivery at completion.
pub trait EventSink: Send + Sync {
    fn emit(&self, ev: crate::data::FOValue);
}

/// The no-op surface, for a caller with no rail to speak into; an absent
/// sink (`None`) behaves identically.
impl EventSink for () {
    fn emit(&self, _ev: crate::data::FOValue) {}
}

/// Shared handle to the run-local structured-event sink.
///
/// Cloning this handle does not extend the lifetime of the run.
pub type SurfaceSink = Arc<dyn EventSink>;

/// A run without an enquiry handler cannot ask the host.
pub fn no_enquiry_handler() -> Error {
    Error::new(Reason::State(Box::new(StateFailure::NoEnquiryHandler)))
}

/// Answers a run's enquiries synchronously.
pub trait EnquiryHandler {
    /// Answer one enquiry synchronously.
    ///
    /// A waiting handler polls the enquiring run's current scope.
    ///
    /// # Errors
    /// Returns `Err` when the host cannot answer `req`, or the stop `scope`
    /// carries.
    fn enquire(
        &self,
        req: crate::data::FOValue,
        scope: &crate::process::Scope,
    ) -> Settled<crate::data::FOValue>;
}

/// Host-installed destination for deferred workers' surface.
///
/// Session-lived, unlike [`SurfaceSink`], and cloned into spawned workers. It
/// receives a settled worker's batch once and a `watch` worker's lines one at
/// a time; where absent, a worker's surface is dropped.
pub trait DeferredSink: Send + Sync {
    /// Deliver surfaced values: a settled worker's whole batch, or one watched line.
    fn deliver(&self, batch: Vec<crate::data::FOValue>);
}

/// Fixed run interfaces, owner scope and terminal authority. A call borrows
/// this alongside `&mut Shell`; the current cancellation scope can vary
/// independently of `home` during evaluation.
#[derive(Clone)]
pub struct Mooring<'a> {
    /// `None` outside a host, which makes [`Self::surface`] the identity.
    pub(crate) surface: Option<SurfaceSink>,
    pub(crate) deferred: Option<Arc<dyn DeferredSink>>,
    /// A child thread cannot send enquiries on the foreground run's channel.
    pub(crate) enquiry: Option<&'a dyn EnquiryHandler>,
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
    pub(crate) deferred: Option<Arc<dyn DeferredSink>>,
    pub(crate) home: ScopeNode,
    pub(crate) cleanup_grace: Duration,
    pub(crate) worker_cap: Option<usize>,
    pub(crate) worker_title: TitlePolicy,
}

impl ThreadMooring {
    pub(crate) fn into_mooring(self) -> Mooring<'static> {
        Mooring {
            surface: self.surface,
            deferred: self.deferred,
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
    /// Child threads inherit the deferred sink and worker policy, but cannot
    /// enquire or borrow the terminal.
    pub(crate) fn for_thread(
        &self,
        node: ScopeNode,
        surface: Option<SurfaceSink>,
    ) -> ThreadMooring {
        ThreadMooring {
            surface,
            deferred: self.deferred.clone(),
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
            deferred: None,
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
        self.enquiry.is_some()
    }

    /// Whether anything is on the other end — what lets a caller skip building
    /// an observation nobody would receive.
    pub(crate) fn has_surface(&self) -> bool {
        self.surface.is_some()
    }

    /// Emit `ev` as [`FOValue`](crate::data::FOValue), replacing closures and
    /// handles with opaque placeholders. A missing sink makes emission a no-op.
    pub fn surface(&self, ev: &Value) {
        if let Some(sink) = self.surface.as_ref() {
            sink.emit(crate::data::FOValue::scrubbed(ev));
        }
    }

    /// Emit an event already encoded as first-order data, if a sink is installed.
    pub fn surface_data(&self, ev: crate::data::FOValue) {
        if let Some(sink) = self.surface.as_ref() {
            sink.emit(ev);
        }
    }

    /// Derive a mooring with `ExplicitLoan` from `Leased`. Returns `None` for
    /// `Denied` or an existing `ExplicitLoan`; leaves `self` unchanged.
    pub fn lend_terminal(&self) -> Option<Self> {
        matches!(self.terminal_access, TerminalAccess::Leased).then(|| Self {
            terminal_access: TerminalAccess::ExplicitLoan,
            ..self.clone()
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::data::{FOValue, OPAQUE_TAG};
    use crate::shell::concurrency::idle_handle;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<FOValue>>);

    impl EventSink for RecordingSink {
        fn emit(&self, ev: FOValue) {
            self.0.lock().unwrap().push(ev);
        }
    }

    fn mooring_with(recorder: Arc<RecordingSink>) -> Mooring<'static> {
        let mut mooring = Mooring::adrift();
        mooring.surface = Some(recorder);
        mooring
    }

    /// A handle reaches the sink as a tagged placeholder.
    #[test]
    fn surface_scrubs_a_handle_instead_of_dropping() {
        let recorder = Arc::new(RecordingSink::default());
        let mooring = mooring_with(recorder.clone());

        mooring.surface(&Value::map(vec![("value".to_string(), idle_handle())]));

        let emitted = recorder.0.lock().unwrap().clone();
        assert_eq!(emitted.len(), 1, "the emission must not be dropped");
        let FOValue::Map { entries } = &emitted[0] else {
            panic!("a map surfaces as a map")
        };
        let (_, value) = entries
            .iter()
            .find(|(k, _)| k == "value")
            .expect("the value key survives");
        assert_eq!(
            *value,
            FOValue::Variant {
                label: OPAQUE_TAG.to_string(),
                payload: Some(
                    FOValue::Map {
                        entries: vec![(
                            "type".to_string(),
                            FOValue::String {
                                value: "handle".to_string()
                            }
                        )]
                        .into()
                    }
                    .into()
                )
            }
        );
    }
}
