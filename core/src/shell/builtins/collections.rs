//! List primitives and the buffered stdin fold. List combinators live in the prelude.

use crate::error::Error;
use crate::fact::{
    AddressableRange, Expected, InvalidCause, InvalidFailure, Reason, ShapeFailure, Utf8Subject,
    ValueShape,
};
use crate::ir::{ValClos, View};
use crate::shell::evaluator::{apply, expr};
use crate::shell::runtime::invalid;
use crate::shell::runtime::{Break, Mooring, Settled, Shell};

/// `range` pays one poll per chunk: a poll would dominate a single push.
const INTERRUPT_POLL_CHUNK: usize = 1024;

/// Ceiling on `range`'s pre-sized `Vec` — a huge span must not ask
/// `with_capacity` for terabytes, which aborts the process rather than
/// erroring.  Past it the vector just grows.
const RANGE_INITIAL_CAP: usize = 1 << 16;

/// `nth i xs`: the position read, at a position computed at run time.
pub(super) fn builtin_nth(args: &[ValClos]) -> Settled<ValClos> {
    let (i, xs) = (&args[0], &args[1]);
    let n = super::strings::as_index(i, "nth", 0)?;
    Ok(expr::position(xs, n)?)
}

/// Counts elements without inspecting their shapes.
pub(super) fn builtin_length(args: &[ValClos]) -> Settled<ValClos> {
    let n = args[0].as_list("length")?.len();
    #[allow(
        clippy::cast_possible_wrap,
        reason = "n is an in-memory element count; a live list cannot exceed i64::MAX"
    )]
    Ok(ValClos::int(n as i64))
}

/// `sort_by` cannot fail, so retain the first incomparable pair's error.
pub(super) fn builtin_sort_indices(args: &[ValClos]) -> Settled<ValClos> {
    let keys = args[0].as_list("sort-indices")?;
    let mut keyed: Vec<_> = keys.iter().zip(0..).collect();
    let mut err: Option<Break> = None;
    keyed.sort_by(|(a, _), (b, _)| {
        a.compare(*b, "sort-indices").unwrap_or_else(|e| {
            err.get_or_insert(e);
            std::cmp::Ordering::Equal
        })
    });
    if let Some(e) = err {
        return Err(e);
    }
    let indices = keyed.into_iter().map(|(_, i)| ValClos::int(i)).collect();
    Ok(ValClos::list(indices))
}

pub(super) fn builtin_range(args: &[ValClos], shell: &Shell) -> Settled<ValClos> {
    let integer = |index: usize| match args[index].view() {
        View::Int(n) => Ok(n),
        _ => Err(Error::new(Reason::Invalid(Box::new(
            InvalidFailure::new(
                "range".into(),
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::Shape(ValueShape::Int),
                    found: args[index].found(),
                }),
            )
            .index(index.into()),
        )))),
    };
    let start = integer(0)?;
    let end = integer(1)?;
    let count = if end > start {
        end.checked_sub(start)
            .and_then(|span| usize::try_from(span).ok())
            .ok_or_else(|| {
                invalid(
                    "range",
                    InvalidCause::AddressableRange(AddressableRange { start, end }),
                )
            })?
    } else {
        0
    };
    let mut out = Vec::with_capacity(count.min(RANGE_INITIAL_CAP));
    let mut i = start;
    let mut since_poll = 0usize;
    while i < end {
        out.push(ValClos::int(i));
        i += 1;
        since_poll += 1;
        if since_poll == INTERRUPT_POLL_CHUNK {
            shell.poll()?;
            since_poll = 0;
        }
    }
    Ok(ValClos::list(out))
}

/// `fold` fed by the byte channel: one line at a time, no list in hand.
pub(super) fn builtin_fold_lines(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let func = &args[0];
    let mut acc = args[1].clone();
    for line in super::util::stdin_lines("fold-lines", shell)? {
        let line =
            crate::shell::runtime::decode_utf8_strict(line?, "fold-lines", Utf8Subject::Input)?;
        // Neither a buffered line nor a saturated native callback polls.
        shell.poll()?;
        acc = apply(func, vec![acc, ValClos::string(line)], mooring, shell)?;
    }
    Ok(acc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::ExitCode as _;

    fn ints(ns: &[i64]) -> ValClos {
        ValClos::list(ns.iter().copied().map(ValClos::int).collect())
    }

    #[test]
    fn sort_indices_is_stable_on_equal_keys() {
        let keys = ints(&[2, 1, 2, 1]);
        assert_eq!(builtin_sort_indices(&[keys]).unwrap(), ints(&[1, 3, 0, 2]));
    }

    #[test]
    fn sort_indices_of_an_empty_list_is_empty() {
        assert_eq!(builtin_sort_indices(&[ints(&[])]).unwrap(), ints(&[]));
    }

    #[test]
    fn sort_indices_orders_ints_and_floats_exactly() {
        let keys = ValClos::list(vec![
            ValClos::int(9_007_199_254_740_993),
            ValClos::float(crate::data::Finite::new(9_007_199_254_740_992.0).unwrap()),
        ]);
        assert_eq!(builtin_sort_indices(&[keys]).unwrap(), ints(&[1, 0]));
    }

    /// Both lines arrive in one read, so the second comes from the buffer
    /// with no read to notice the cancellation.
    #[test]
    fn fold_lines_polls_cancellation_between_lines() {
        let func = ValClos::builtin(std::sync::Arc::new(crate::builtin::BuiltinEntry::new(
            "cancel-home".into(),
            crate::typecheck::builtins::scheme::re_find_match,
            "test callback",
            crate::builtin::BuiltinBody::Static(|args, mooring, _| {
                mooring
                    .home
                    .cancel(crate::process::CancelCause::Interrupted);
                Ok(args[0].clone())
            }),
        )));
        let mut shell = crate::test_helper::core_shell();
        let m = Mooring::adrift();
        shell.scope = crate::process::Scope::clone(&m.home);
        shell.io.stdin = crate::io::Source::Reader(
            crate::io::SourceReader::from_bytes(b"a\nb\n".to_vec()).expect("stdin pipe"),
        );
        let err = builtin_fold_lines(&[func, ValClos::string("")], &m, &mut shell)
            .expect_err("a cancelled scope must abort fold-lines");
        assert_eq!(err.code(), 130);
    }

    #[test]
    fn long_range_polls_past_the_chunk() {
        let mut shell = crate::test_helper::core_shell();
        let m = Mooring::adrift();
        shell.scope = crate::process::Scope::clone(&m.home);
        m.home.cancel(crate::process::CancelCause::Interrupted);
        let err = builtin_range(&[ValClos::int(0), ValClos::int(4096)], &shell)
            .expect_err("a long range under a cancelled scope must abort");
        assert_eq!(err.code(), 130);
    }

    /// The other half of the chunk contract: a short range is cheap because
    /// it never polls, so a cancelled scope does not stop it.
    #[test]
    fn short_range_pays_no_poll() {
        let mut shell = crate::test_helper::core_shell();
        let m = Mooring::adrift();
        shell.scope = crate::process::Scope::clone(&m.home);
        m.home.cancel(crate::process::CancelCause::Interrupted);
        let v = builtin_range(&[ValClos::int(0), ValClos::int(10)], &shell)
            .expect("a short range pays no poll and completes");
        assert_eq!(v.as_list("range").expect("list").len(), 10);
    }

    #[test]
    fn range_start_and_end_shape_backstops_keep_the_argument_index() {
        let shell = crate::test_helper::core_shell();
        for (args, index) in [
            ([ValClos::UNIT, ValClos::int(1)], 0usize),
            ([ValClos::int(1), ValClos::UNIT], 1usize),
        ] {
            let Err(Break::Error(error)) = builtin_range(&args, &shell) else {
                panic!("invalid range operand")
            };
            assert!(
                matches!(error.reason, Reason::Invalid(f) if f.path == [crate::fact::DataStep::Index(index.into())] && matches!(&f.cause, InvalidCause::Shape(_)))
            );
        }
    }
}
