//! Evaluator failures, escapes and thread endings.

use super::{Shell, Value};
use crate::error::{Error, Provenance};
use crate::fact::{Done, Ending, ExitCode, FailureCode, StandardStream};
use crate::io::Io;
use crate::process::{CancelCause, Cancellation, Scope, ScopeId};
use crate::source::{SourceDb, Span};
use std::num::NonZeroU8;

/// A stop: consumed by its owner, caught by no `try`.
#[derive(Debug, Clone)]
pub struct Stop {
    pub cause: CancelCause,
    /// The outermost node whose own flag attains the join; `None` for a
    /// stop no node minted (the closed-stdout stop), the top's.
    pub owner: Option<ScopeId>,
    /// Where it unwound through, for the caret.
    pub at: Option<Provenance>,
}

impl FailureCode for Stop {
    fn failure_code(&self) -> NonZeroU8 {
        self.cause.failure_code()
    }
}

/// Non-catchable exits from a delimited scope.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Escape {
    /// `exit n`: the host's alone.
    #[error("exit {0}")]
    Exit(u8),
    /// A stop.
    #[error("{}", .0.cause.message())]
    Stopped(Stop),
}

/// What `try` decides about: `Error` is catchable; `Escape` propagates.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Break {
    #[error("{0}")]
    Error(Error),
    #[error("{0}")]
    Escape(Escape),
}

impl ExitCode for Break {
    fn code(&self) -> u8 {
        match self {
            Self::Error(error) => error.failure_code().get(),
            Self::Escape(Escape::Exit(code)) => *code,
            Self::Escape(Escape::Stopped(stop)) => stop.failure_code().get(),
        }
    }
}

impl Break {
    /// Rewrites a catchable error; an escape passes through untouched.
    pub fn map_error(self, f: impl FnOnce(Error) -> Error) -> Self {
        match self {
            Self::Error(e) => Self::Error(f(e)),
            escape @ Self::Escape(_) => escape,
        }
    }

    /// The provenance slot for an error or stop.
    fn prov_slot(&mut self) -> Option<&mut Option<Provenance>> {
        match self {
            Self::Error(e) => Some(&mut e.provenance),
            Self::Escape(Escape::Stopped(stop)) => Some(&mut stop.at),
            Self::Escape(Escape::Exit(_)) => None,
        }
    }

    /// Sets provenance only if it is unset.
    pub(crate) fn claimed_by(mut self, provenance: impl FnOnce() -> Provenance) -> Self {
        if let Some(slot) = self.prov_slot() {
            slot.get_or_insert_with(provenance);
        }
        self
    }

    /// Claims an unset provenance for the frame `name` at `span`; a span the
    /// session cannot resolve claims nothing.
    pub(crate) fn locate(self, name: &str, span: Option<Span>, shell: &Shell) -> Self {
        match span {
            Some(span) if shell.shows(span) => {
                self.claimed_by(|| Provenance::live(name.to_owned(), span))
            }
            _ => self,
        }
    }

    /// Create a stop with unset provenance.
    pub(crate) fn stopped(cause: CancelCause, owner: Option<ScopeId>) -> Self {
        Self::Escape(Escape::Stopped(Stop {
            cause,
            owner,
            at: None,
        }))
    }

    /// Precedence: reader-gone stops naming an owner, errors, exits, then
    /// other stops ordered by cause.
    pub(crate) fn rank(&self) -> u8 {
        match self {
            Self::Escape(Escape::Stopped(Stop {
                cause: CancelCause::ReaderGone,
                owner: Some(_),
                ..
            })) => 0,
            Self::Error(_) => 1,
            Self::Escape(Escape::Exit(_)) => 2,
            Self::Escape(Escape::Stopped(Stop { cause, .. })) => 3 + *cause as u8,
        }
    }

    /// Both are stops of one cause naming one owner.
    fn same_stop(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Escape(Escape::Stopped(a)), Self::Escape(Escape::Stopped(b)))
                if a.cause == b.cause && a.owner == b.owner
        )
    }

    /// Use the cancellation in force on the wait scope, or report the given
    /// cause as an unnamed stop for the host.
    pub(crate) fn cancelled(cause: CancelCause, scope: &Scope) -> Self {
        match scope.in_force() {
            Some(join) => Self::from(join),
            None => Self::stopped(cause, None),
        }
    }
}

/// Result whose error is a [`Break`].
pub type Settled<T> = Result<T, Break>;

impl From<Error> for Break {
    fn from(e: Error) -> Self {
        Self::Error(e)
    }
}

impl From<Escape> for Break {
    fn from(e: Escape) -> Self {
        Self::Escape(e)
    }
}

impl From<Cancellation> for Break {
    fn from(cancellation: Cancellation) -> Self {
        Self::stopped(cancellation.cause, Some(cancellation.owner))
    }
}

/// Read the owner's cancellation after the body settles. Keep an explicit exit,
/// a higher-ranked ending, or a stop with the same cause and owner (and its
/// provenance). A tie between different stop owners goes to the closing poll.
fn final_poll(settled: Settled<Value>, node: &Scope) -> Settled<Value> {
    let Some(join) = node.in_force().map(Break::from) else {
        return settled;
    };
    match settled {
        exit @ Err(Break::Escape(Escape::Exit(_))) => exit,
        Err(held) if held.rank() > join.rank() || held.same_stop(&join) => Err(held),
        _ => Err(join),
    }
}

impl Shell {
    /// Run `body` with panic capture, poll `home` at exit, and give an unlocated
    /// error or stop the last call site.
    pub(crate) fn base(
        &mut self,
        home: &Scope,
        body: impl FnOnce(&mut Self) -> Settled<Value>,
    ) -> End {
        End::of(|| {
            let settled = final_poll(body(self), home);
            settled.map_err(|b| b.claimed_by(|| self.local.audit.call_site().clone()))
        })
    }
}

/// The panic text of [`End::unreported`].
pub(crate) const UNREPORTED: &str = "ended without reporting how it ended";

/// How a thread's body, or a run, ended.
pub type End = Ending<Value, Error, Stop>;

impl End {
    pub(crate) fn of(body: impl FnOnce() -> Settled<Value>) -> Self {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
            Ok(settled) => Self::settled(settled),
            Err(payload) => Self::Panic(panic_text(&*payload)),
        }
    }

    /// An ending that never reached its reader: a worker or stage thread
    /// that never ran, or panicked before reporting, or a stage its collector
    /// never filed.
    pub(crate) fn unreported() -> Self {
        Self::Panic(UNREPORTED.into())
    }

    pub(crate) fn settled(settled: Settled<Value>) -> Self {
        match settled {
            Ok(value) => Self::Ok(value),
            Err(Break::Error(error)) => Self::Err(error),
            Err(Break::Escape(Escape::Exit(code))) => Self::Exited(code),
            Err(Break::Escape(Escape::Stopped(stop))) => Self::Stopped(stop),
        }
    }

    /// Finalize a worker's own stdout and stderr before publishing its ending.
    /// Each stream is attempted even if the other panics; an existing panic
    /// wins, then stdout's, then stderr's. A line that finds no reader outranks
    /// a value and a failure; one that is refused, a value.
    pub(crate) fn flush_streams(mut self, io: &Io, scope: &Scope) -> Self {
        for (sink, stream) in [
            (&io.stdout, StandardStream::Stdout),
            (&io.stderr, StandardStream::Stderr),
        ] {
            let flushed = Self::of(|| {
                Shell::landed(sink.flush_pending(scope), sink, stream).map(|()| Value::UNIT)
            });
            self = match (self, flushed) {
                (panic @ Self::Panic(_), _) | (_, panic @ Self::Panic(_)) => panic,
                (Self::Ok(_), lost @ Self::Err(_))
                | (Self::Ok(_) | Self::Err(_), lost @ Self::Stopped(_)) => lost,
                (end, _) => end,
            };
        }
        self
    }

    /// Resolve local provenance and witnesses before leaving.
    pub(crate) fn leaving(self, sources: &SourceDb) -> Self {
        match self {
            Self::Err(error) => Self::Err(error.leaving(sources)),
            Self::Stopped(mut stop) => {
                stop.at = stop.at.map(|provenance| provenance.leaving(sources));
                Self::Stopped(stop)
            }
            end => end,
        }
    }

    /// Back into the machine's currency, a panic resumed.
    ///
    /// # Errors
    /// A failure, exit or stop becomes the corresponding [`Break`].
    pub fn into_settled(self) -> Settled<Value> {
        match self {
            Self::Ok(value) => Ok(value),
            Self::Err(error) => Err(error.into()),
            Self::Exited(code) => Err(Escape::Exit(code).into()),
            Self::Stopped(stop) => Err(Escape::Stopped(stop).into()),
            Self::Panic(text) => std::panic::resume_unwind(Box::new(text)),
        }
    }

    /// The record minted against `shell`, the stop's cause.
    pub(crate) fn done(&self, shell: &Shell) -> Done {
        match self {
            Self::Ok(_) => Done::Ok(()),
            Self::Err(error) => Done::Err(error.fact(shell).record()),
            Self::Exited(code) => Done::Exited(*code),
            Self::Stopped(stop) => Done::Stopped(stop.cause),
            Self::Panic(text) => Done::Panic(text.clone()),
        }
    }
}

/// The message of a recovered panic payload, for either string shape.
pub(crate) fn panic_text(payload: &dyn std::any::Any) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&'static str>().map(|s| (*s).into()))
        .unwrap_or_else(|| "non-string payload".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Place;
    use crate::fact::Reason;
    use crate::process::{CancelCause as C, RootCause, ScopeNode, SessionScope};
    use crate::source::{Source, SourceDb, SourceOrigin};

    fn stopped(result: Settled<Value>) -> Stop {
        match result {
            Err(Break::Escape(Escape::Stopped(stop))) => stop,
            other => panic!("not a stop: {other:?}"),
        }
    }

    fn node_under(cause: C) -> ScopeNode {
        let node = SessionScope::default().child();
        node.cancel(cause);
        node
    }

    #[test]
    fn a_cancellation_is_a_stop_naming_its_outermost_owner() {
        let root = SessionScope::default();
        let child = root.child();
        root.cancel(RootCause::Terminated);
        child.cancel(C::Terminated);
        let stop = stopped(Err(child.poll().expect_err("cancelled").into()));
        assert_eq!(
            (stop.cause, stop.owner, stop.at),
            (C::Terminated, Some(root.id()), None)
        );
    }

    /// The node's own cause replaces a result or a lesser stop, and keeps the
    /// place of the same stop already located. An `exit` passes it, and so
    /// does an error when only the reader is gone.
    #[test]
    fn a_final_poll_answers_with_the_cause_in_force() {
        let node = node_under(C::Interrupted);
        let at = || {
            Some(crate::error::Provenance::resolved(
                "sleep",
                crate::test_helper::site(),
            ))
        };
        let stop = |owner, at| {
            let cause = C::Interrupted;
            Err(Break::Escape(Escape::Stopped(Stop { cause, owner, at })))
        };
        let other = SessionScope::default().child().id();
        for (ended, place) in [
            (Ok(Value::UNIT), None),
            (stop(Some(node.id()), at()), at()),
            (stop(Some(other), at()), None),
        ] {
            let stop = stopped(final_poll(ended, &node));
            assert_eq!(
                (stop.cause, stop.owner, stop.at),
                (C::Interrupted, Some(node.id()), place)
            );
        }
        let aborted = node_under(C::Aborted);
        assert_eq!(
            stopped(final_poll(stop(None, None), &aborted)).cause,
            C::Aborted
        );
        let exited = final_poll(Err(Escape::Exit(3).into()), &aborted);
        assert!(matches!(exited, Err(Break::Escape(Escape::Exit(3)))));
        for calm in [SessionScope::default().child(), node_under(C::ReaderGone)] {
            let failed = Err(Error::new(Reason::raised(std::num::NonZeroU8::MIN, "x")).into());
            assert!(matches!(final_poll(failed, &calm), Err(Break::Error(_))));
        }
    }

    /// A base reads its node once more after its body, claims the call site
    /// for an unlocated failure or stop, and ends a panic as `Panic`.
    #[test]
    fn a_base_polls_once_more_claims_its_site_and_catches_a_panic() {
        let mut shell = crate::test_helper::core_shell();
        let node = SessionScope::default().child();
        let ended = shell.base(&node, |_| {
            node.cancel(C::ReaderGone);
            Ok(Value::UNIT)
        });
        assert!(matches!(
            ended,
            End::Stopped(Stop { cause: C::ReaderGone, owner: Some(id), at: Some(_) }) if id == node.id()
        ));
        let calm = SessionScope::default().child();
        let failed = shell.base(&calm, |_| {
            Err(Error::new(Reason::raised(std::num::NonZeroU8::MIN, "x")).into())
        });
        assert!(matches!(failed, End::Err(error) if error.provenance.is_some()));
        let panicked = shell.base(&calm, |_| panic!("boom"));
        assert!(matches!(panicked, End::Panic(text) if text == "boom"));
    }

    /// A forked registry keeps its inherited ids live and resolves the rest,
    /// in an error, its witness and a stop.
    #[test]
    fn an_ending_resolves_provenance_past_the_forked_prefix() {
        let source = |name: &str| Source::from_text(SourceOrigin::named(name), "a\nb\n");
        let mut parent = SourceDb::default();
        let inherited = parent.register(source("parent"));
        let mut child = parent.fork();
        let own = child.register(source("own"));
        let ends = |file| {
            let span = Span::new(file, 2, 3);
            let at = Some(Provenance::live("fail", span));
            let mut error =
                Error::new(Reason::raised(std::num::NonZeroU8::MIN, "x")).with_witness(Some(span));
            error.provenance.clone_from(&at);
            let stop = Stop {
                cause: C::Cancelled,
                owner: None,
                at,
            };
            let left = [End::Err(error), End::Stopped(stop)].map(|end| end.leaving(&child));
            let [End::Err(error), End::Stopped(stop)] = left else {
                unreachable!("an ending keeps its kind")
            };
            let place = |at: Option<Provenance>| at.expect("located").place;
            [
                error.witness().expect("a witness").clone(),
                place(error.provenance),
                place(stop.at),
            ]
        };
        assert!(
            ends(inherited)
                .iter()
                .all(|at| matches!(at, Place::Live(_)))
        );
        for place in ends(own) {
            let Place::Resolved(site) = place else {
                panic!("the parent never held this file: {place:?}")
            };
            assert_eq!((&*site.script, site.line), ("own", 2));
        }
    }
}
