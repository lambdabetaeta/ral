//! The evaluator's control-flow currencies: `Escape` and `Break` for exits.

use super::{Shell, Value};
use crate::error::{Error, Provenance};
use crate::fact::{Done, Ending, ExitCode, FailureCode};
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
#[derive(Debug, Clone)]
pub enum Escape {
    /// `exit n`: the host's alone.
    Exit(u8),
    /// A stop.
    Stopped(Stop),
}

impl std::fmt::Display for Escape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exit(code) => write!(f, "exit {code}"),
            Self::Stopped(Stop { cause, .. }) => f.write_str(cause.message()),
        }
    }
}

/// What `try` decides about: `Error` is catchable; `Escape` propagates.
#[derive(Debug, Clone)]
pub enum Break {
    Error(Error),
    Escape(Escape),
}

impl std::fmt::Display for Break {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Error(e) => e.fmt(f),
            Self::Escape(e) => e.fmt(f),
        }
    }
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

    /// The one slot a failure's provenance lives in; an `exit` has none.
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
            Some(span) if shell.session.sources.get(span.file).is_some() => {
                self.claimed_by(|| Provenance::live(name.to_owned(), span))
            }
            _ => self,
        }
    }

    /// The one minting site for a stop: every poll point, every write a
    /// sink stopped, every child's teardown.
    pub(crate) fn stopped(cause: CancelCause, owner: Option<ScopeId>) -> Self {
        Self::Escape(Escape::Stopped(Stop {
            cause,
            owner,
            at: None,
        }))
    }

    /// The one order of endings, a pipeline's fold's and a closing poll's: a
    /// reader-gone stop naming a node contributes nothing, being a collector
    /// above's to consume; then `Error < Exit < Stopped c`, stops by cause.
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

    /// A child cancelled under `scope`, the current scope it was waited
    /// under: a stop carrying the join on it.  The join is `None` when the
    /// cause came from a collector's own `sent` alone (an anchor's death,
    /// written on an external stage): the stop is then unnamed, nobody's but
    /// the host's.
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

/// A base frame's closing poll, the first half of its return clause: the
/// owner's node is read once more after the body settled, so a stop that
/// landed after the body's last poll is not lost.  The join supersedes what
/// the body ended in unless that outranks it ([`Break::rank`]) or is the join
/// itself, located, kept for its caret; an equal stop naming another owner is
/// superseded, or a worker's switch would convert the wrong owner's stop.  An
/// `exit` has already left.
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
    /// The one base frame, a run's, a worker's or a stage's: `body` under
    /// `catch_unwind`, then its return clause's closing poll on `home`, and an
    /// unlocated failure or stop claimed for the last call site.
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

    /// Finalize the thread's own stdout and stderr before publishing its ending.
    /// Each stream is attempted even if the other panics; an existing panic
    /// wins, then stdout's, then stderr's.
    pub(crate) fn flush_streams(mut self, io: &mut Io) -> Self {
        for sink in [&mut io.stdout, &mut io.stderr] {
            let flushed = Self::of(|| {
                sink.flush_pending();
                Ok(Value::UNIT)
            });
            self = match (self, flushed) {
                (panic @ Self::Panic(_), _) | (_, panic @ Self::Panic(_)) => panic,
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
    use crate::fact::Reason;
    use crate::process::{CancelCause as C, RootCause, ScopeNode, SessionScope};
    use crate::source::FileId;

    fn nz(n: u8) -> NonZeroU8 {
        NonZeroU8::new(n).unwrap()
    }

    #[test]
    fn cancellation_becomes_a_noncatchable_stop_naming_its_owner() {
        let root = SessionScope::default();
        let child = root.child();
        root.cancel(RootCause::Terminated);
        child.cancel(C::Terminated);

        let stop = Break::from(child.poll().expect_err("cancelled"));
        assert!(matches!(
            stop,
            Break::Escape(Escape::Stopped(Stop {
                cause: C::Terminated,
                owner: Some(owner),
                at: None,
            })) if owner == root.id()
        ));
    }

    fn stopped(cause: C, owner: Option<ScopeId>, at: Option<Provenance>) -> Settled<Value> {
        Err(Break::Escape(Escape::Stopped(Stop { cause, owner, at })))
    }

    fn node_under(cause: C) -> ScopeNode {
        let node = SessionScope::default().child();
        node.cancel(cause);
        node
    }

    #[test]
    fn final_poll_prefers_the_join_and_keeps_a_located_equal() {
        let sp = || Provenance::live("sleep", Span::new(FileId(1), 0, 4));
        let node = node_under(C::Interrupted);
        let cause = |r: Settled<Value>| match r {
            Err(Break::Escape(Escape::Stopped(Stop { cause, owner, at }))) => (cause, owner, at),
            other => panic!("not a stop: {other:?}"),
        };

        assert_eq!(
            cause(final_poll(Ok(Value::UNIT), &node)),
            (C::Interrupted, Some(node.id()), None)
        );
        assert_eq!(
            cause(final_poll(
                stopped(C::Interrupted, Some(node.id()), Some(sp())),
                &node
            )),
            (C::Interrupted, Some(node.id()), Some(sp()))
        );
        let other = crate::process::SessionScope::default().child().id();
        assert_eq!(
            cause(final_poll(
                stopped(C::Interrupted, Some(other), Some(sp())),
                &node
            )),
            (C::Interrupted, Some(node.id()), None)
        );
        let aborted = node_under(C::Aborted);
        assert_eq!(
            cause(final_poll(stopped(C::Interrupted, None, None), &aborted)).0,
            C::Aborted
        );
        assert!(matches!(
            final_poll(Err(Break::Escape(Escape::Exit(3))), &aborted),
            Err(Break::Escape(Escape::Exit(3)))
        ));
        let calm = SessionScope::default().child();
        assert!(matches!(
            final_poll(Err(Error::new(Reason::raised("x")).into()), &calm),
            Err(Break::Error(e)) if e.failure_code() == nz(1)
        ));
        let cut = node_under(C::ReaderGone);
        assert!(matches!(
            final_poll(Err(Error::new(Reason::raised("x")).into()), &cut),
            Err(Break::Error(e)) if e.failure_code() == nz(1)
        ));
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
            End::Stopped(Stop {
                cause: C::ReaderGone,
                owner: Some(owner),
                at: Some(_),
            }) if owner == node.id()
        ));
        let calm = SessionScope::default().child();
        assert!(matches!(
            shell.base(&calm, |_| Err(Error::new(Reason::raised("x")).into())),
            End::Err(Error {
                provenance: Some(_),
                ..
            })
        ));
        assert!(matches!(
            shell.base(&calm, |_| panic!("boom")),
            End::Panic(text) if text == "boom"
        ));
    }

    /// A forked registry keeps its inherited ids live and resolves the rest:
    /// both an error's and a stop's provenance, as a stage thread's ending
    /// carries either out of its shell.
    #[test]
    fn an_ending_resolves_provenance_past_the_forked_prefix() {
        use crate::error::Place;
        use crate::source::{Source, SourceDb, SourceOrigin};
        let source = |name: &str| Source::from_text(SourceOrigin::named(name), "a\nb\n");
        let mut parent = SourceDb::default();
        let inherited = parent.register(source("parent"));
        let mut child = parent.fork();
        let own = child.register(source("own"));
        let live = |file| Provenance::live("fail", Span::new(file, 2, 3));

        let mut raised =
            Error::new(Reason::raised("x")).with_witness(Some(Span::new(inherited, 2, 3)));
        raised.provenance = Some(live(inherited));
        let kept = End::Err(raised).leaving(&child);
        assert!(matches!(
            kept,
            End::Err(ref error)
                if matches!(error.provenance, Some(Provenance { place: Place::Live(_), .. }))
                    && matches!(error.witness(), Some(Place::Live(_)))
        ));

        let mut local = Error::new(Reason::raised("x")).with_witness(Some(Span::new(own, 2, 3)));
        local.provenance = Some(live(own));
        let End::Err(resolved) = End::Err(local).leaving(&child) else {
            unreachable!()
        };
        let Some(Place::Resolved(witness_site)) = resolved.witness() else {
            panic!(
                "a witness into the child's own file resolves: {:?}",
                resolved.witness()
            )
        };
        assert_eq!((&*witness_site.script, witness_site.line), ("own", 2));

        let End::Stopped(stop) = (End::Stopped(Stop {
            cause: C::Cancelled,
            owner: None,
            at: Some(live(own)),
        }))
        .leaving(&child) else {
            unreachable!()
        };
        let Some(Provenance {
            name,
            place: Place::Resolved(site),
        }) = stop.at
        else {
            panic!("a stop into the child's own file resolves: {:?}", stop.at)
        };
        assert_eq!((&*name, &*site.script, site.line), ("fail", "own", 2));
    }
}
