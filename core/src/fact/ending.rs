use super::{ErrorFact, ErrorRecord, Failure, Reason};
use crate::data::FOValue;
use crate::data::datum::{self, Datum};
use crate::fact::DecodeFailure;
use crate::process::CancelCause;
use crate::ty::{Ty, Typed, closed_variant};
use crate::variant;
use std::borrow::Cow;
use std::convert::Infallible;
use std::num::NonZeroU8;

/// `Ending` labels used by the codec and type checker.
pub mod tag {
    pub const OK: &str = "ok";
    pub const ERR: &str = "err";
    pub const EXITED: &str = "exited";
    pub const STOPPED: &str = "stopped";
    pub const PANIC: &str = "panic";
    pub const ALL: [&str; 5] = [OK, ERR, EXITED, STOPPED, PANIC];
}

/// The status a panicked base reports: Rust's own.
pub const PANIC_CODE: u8 = 101;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending<V, F, S> {
    Ok(V),
    Err(F),
    Exited(u8),
    Stopped(S),
    /// A defect, not a signal: re-raising resumes the unwind.
    Panic(String),
}

/// The ending visible to a `guard` release. A panic skips the release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitCase<F> {
    Ok,
    Err(F),
    Exited(u8),
    Stopped(CancelCause),
}

impl<F: Datum> Datum for ExitCase<F> {
    fn encode(self) -> FOValue {
        match self {
            Self::Ok => datum::tag(tag::OK, None),
            Self::Err(f) => datum::tag(tag::ERR, Some(f.encode())),
            Self::Exited(n) => datum::tag(tag::EXITED, Some(n.encode())),
            Self::Stopped(s) => datum::tag(tag::STOPPED, Some(s.encode())),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags = [tag::OK, tag::ERR, tag::EXITED, tag::STOPPED];
        let (label, payload) = datum::tagged(v, &tags)?;
        match label {
            tag::OK => datum::payload(label, payload).map(|()| Self::Ok),
            tag::ERR => datum::payload(label, payload).map(Self::Err),
            tag::EXITED => datum::payload(label, payload).map(Self::Exited),
            tag::STOPPED => datum::payload(label, payload).map(Self::Stopped),
            _ => Err(datum::unknown_tag(label, &tags)),
        }
    }
}

impl<F: Typed> Typed for ExitCase<F> {
    fn ty() -> Ty {
        closed_variant(&[
            (tag::OK, Ty::unit()),
            (tag::ERR, F::ty()),
            (tag::EXITED, Ty::int()),
            (tag::STOPPED, CancelCause::ty()),
        ])
    }
}

/// The process status of what can end in success. Enum matching allocates
/// and locks nothing: a signal handler may call it.
pub trait ExitCode {
    fn code(&self) -> u8;
}

impl<T: ExitCode + ?Sized> ExitCode for &T {
    fn code(&self) -> u8 {
        T::code(self)
    }
}

/// A failure's status: never the code that means success.
pub trait FailureCode {
    fn failure_code(&self) -> NonZeroU8;
}

impl<T: FailureCode + ?Sized> FailureCode for &T {
    fn failure_code(&self) -> NonZeroU8 {
        T::failure_code(self)
    }
}

impl<V, F, S> Ending<V, F, S> {
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Ok(_) => tag::OK,
            Self::Err(_) => tag::ERR,
            Self::Exited(_) => tag::EXITED,
            Self::Stopped(_) => tag::STOPPED,
            Self::Panic(_) => tag::PANIC,
        }
    }

    pub fn map<V2, F2, S2>(
        self,
        v: impl FnOnce(V) -> V2,
        f: impl FnOnce(F) -> F2,
        s: impl FnOnce(S) -> S2,
    ) -> Ending<V2, F2, S2> {
        match self {
            Self::Ok(x) => Ending::Ok(v(x)),
            Self::Err(x) => Ending::Err(f(x)),
            Self::Exited(n) => Ending::Exited(n),
            Self::Stopped(x) => Ending::Stopped(s(x)),
            Self::Panic(t) => Ending::Panic(t),
        }
    }

    /// The ok/err half handed over as data, or the rest to re-raise.
    ///
    /// # Errors
    /// The exited, stopped or panicked ending, unchanged.
    pub fn outcome(self) -> Result<Result<V, F>, Ending<Infallible, Infallible, S>> {
        match self {
            Self::Ok(v) => Ok(Ok(v)),
            Self::Err(f) => Ok(Err(f)),
            Self::Exited(n) => Err(Ending::Exited(n)),
            Self::Stopped(s) => Err(Ending::Stopped(s)),
            Self::Panic(t) => Err(Ending::Panic(t)),
        }
    }
}

impl<S> Ending<Infallible, Infallible, S> {
    /// Back into any ending: the halts embed unchanged.
    pub fn widen<V, F>(self) -> Ending<V, F, S> {
        match self {
            Self::Ok(never) | Self::Err(never) => match never {},
            Self::Exited(n) => Ending::Exited(n),
            Self::Stopped(s) => Ending::Stopped(s),
            Self::Panic(t) => Ending::Panic(t),
        }
    }
}

impl<V, F: FailureCode, S: FailureCode> ExitCode for Ending<V, F, S> {
    fn code(&self) -> u8 {
        match self {
            Self::Ok(_) => 0,
            Self::Err(f) => f.failure_code().get(),
            Self::Exited(n) => *n,
            Self::Stopped(s) => s.failure_code().get(),
            Self::Panic(_) => PANIC_CODE,
        }
    }
}

impl<V, F, S> From<Result<V, F>> for Ending<V, F, S> {
    fn from(result: Result<V, F>) -> Self {
        match result {
            Ok(v) => Self::Ok(v),
            Err(f) => Self::Err(f),
        }
    }
}

variant!(<V: Datum, F: Datum, S: Datum> Ending<V, F, S> {
    Ok(V): tag::OK,
    Err(F): tag::ERR,
    Exited(u8): tag::EXITED,
    Stopped(S): tag::STOPPED,
    Panic(String): tag::PANIC,
});

impl<V: Typed, F: Typed, S: Typed> Typed for Ending<V, F, S> {
    fn ty() -> Ty {
        closed_variant(&[
            (tag::OK, V::ty()),
            (tag::ERR, F::ty()),
            (tag::EXITED, Ty::int()),
            (tag::STOPPED, S::ty()),
            (tag::PANIC, Ty::string()),
        ])
    }
}

impl FailureCode for CancelCause {
    fn failure_code(&self) -> NonZeroU8 {
        match self {
            Self::ReaderGone => const { NonZeroU8::new(141).unwrap() },
            Self::Interrupted => const { NonZeroU8::new(130).unwrap() },
            Self::Cancelled | Self::Terminated => const { NonZeroU8::new(143).unwrap() },
            Self::TimedOut => const { NonZeroU8::new(124).unwrap() },
            Self::Aborted => const { NonZeroU8::new(131).unwrap() },
        }
    }
}

impl FailureCode for Reason {
    fn failure_code(&self) -> NonZeroU8 {
        match self {
            Self::Process(process) => process.failure.failure_code(),
            Self::TimedOut => CancelCause::TimedOut.failure_code(),
            Self::Cancelled => CancelCause::Cancelled.failure_code(),
            Self::Raised(claim) => claim.status,
            Self::Denied(_)
            | Self::Io(_)
            | Self::Invalid(_)
            | Self::Evaluation(_)
            | Self::State(_)
            | Self::Launch(_)
            | Self::Protocol(_)
            | Self::Host(_)
            | Self::Invariant(_) => NonZeroU8::MIN,
        }
    }
}

impl FailureCode for Failure {
    fn failure_code(&self) -> NonZeroU8 {
        use crate::process::outcome::failure_byte;
        match self {
            Self::Exited(n) => failure_byte(*n),
            Self::Signaled(n) => failure_byte(128_i32.saturating_add(*n)),
            Self::NotFound => const { NonZeroU8::new(127).unwrap() },
            Self::NotRunnable(_) => const { NonZeroU8::new(126).unwrap() },
        }
    }
}

impl FailureCode for ErrorFact {
    fn failure_code(&self) -> NonZeroU8 {
        self.reason.failure_code()
    }
}

impl FailureCode for ErrorRecord {
    fn failure_code(&self) -> NonZeroU8 {
        self.status
    }
}

/// A worker's ending: what `done` carries, `workers` lists and hosts keep.
pub type Done = Ending<(), ErrorRecord, CancelCause>;

impl Done {
    /// The head and its detail; a failure's detail is its `message`.
    pub fn parts(&self) -> (Cow<'static, str>, Option<&str>) {
        match self {
            Self::Ok(()) => ("returned".into(), None),
            Self::Err(f) => ("failed".into(), Some(f.message.as_str())),
            Self::Exited(n) => (format!("ran `exit {n}`").into(), None),
            Self::Stopped(s) => (s.message().into(), None),
            Self::Panic(t) => ("panicked".into(), Some(t.as_str())),
        }
    }

    /// `head` or `head: detail`: the one line every host shows.
    pub fn said(&self) -> String {
        let (head, detail) = self.parts();
        match detail {
            Some(detail) => format!("{head}: {detail}"),
            None => head.into_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{DecodeCause, Expected, Found, ValueShape};
    use crate::ty::TyNode;
    use strum::VariantArray as _;

    fn dones() -> [Done; 5] {
        let site = crate::test_helper::site();
        [
            Done::Ok(()),
            Done::Err(ErrorFact::new(Reason::raised("boom"), "fail".into(), site).record()),
            Done::Exited(3),
            Done::Stopped(CancelCause::TimedOut),
            Done::Panic("kaput".into()),
        ]
    }

    #[test]
    fn a_worker_converts_only_a_cancel_or_a_timeout() {
        for cause in CancelCause::VARIANTS.iter().copied() {
            let reason = Reason::stopped(cause);
            if matches!(cause, CancelCause::Cancelled | CancelCause::TimedOut) {
                let reason = reason.expect("a worker's own stop");
                assert_eq!(reason.failure_code(), cause.failure_code());
                assert_eq!(reason.describe(), cause.message());
            } else {
                assert_eq!(reason, None, "{cause:?} is the host's");
            }
        }
    }

    #[test]
    fn a_done_crosses_under_the_tags_of_its_type() {
        for done in dones() {
            let encoded = done.clone().encode();
            let label = datum::untag(&encoded).map(|(label, _)| label);
            assert_eq!(label, Some(done.tag()));
            assert_eq!(Done::decode(&encoded), Ok(done));
        }
        let ty = Done::ty();
        let TyNode::Variant(row) = ty.node() else {
            panic!("an ending has a variant type");
        };
        assert!(!row.is_open());
        assert!(row.fields().map(|(label, _)| label.name()).eq(tag::ALL));

        let arms: Vec<_> = (row.fields())
            .filter(|(label, _)| label.name() != tag::PANIC)
            .map(|(label, ty)| (label.name(), ty.clone()))
            .collect();
        assert_eq!(ExitCase::<ErrorRecord>::ty(), closed_variant(&arms));
    }

    #[test]
    fn an_exit_case_reads_and_refuses_payloads_as_an_ending_does() {
        for case in [
            ExitCase::Ok,
            ExitCase::Err(7_i64),
            ExitCase::Exited(3),
            ExitCase::Stopped(CancelCause::TimedOut),
        ] {
            assert_eq!(ExitCase::decode(&case.clone().encode()), Ok(case));
        }
        let mismatch = |shape| {
            DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Shape(shape),
                found: Found::Bool(false),
            })
        };
        let missing = DecodeFailure::new(DecodeCause::MissingPayload(tag::EXITED.into()));
        for (label, payload, refusal) in [
            (tag::EXITED, None, missing),
            (
                tag::EXITED,
                Some(false.encode()),
                mismatch(ValueShape::Int).payload(tag::EXITED),
            ),
            (
                tag::OK,
                Some(false.encode()),
                mismatch(ValueShape::Unit).payload(tag::OK),
            ),
        ] {
            let wire = datum::tag(label, payload);
            assert_eq!(ExitCase::<()>::decode(&wire), Err(refusal.clone()));
            assert_eq!(Ending::<(), (), CancelCause>::decode(&wire), Err(refusal));
        }
    }
}
