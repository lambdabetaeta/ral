//! List combinators — `each`, `map`, `filter`, `sort-list-by`,
//! `fold`, `fold-lines` — the `range` constructor, and `nth`.
//!
//! Neither a combinator nor its per-element applications is an observation:
//! whatever effects an element's body performs land in the enclosing trail
//! unwrapped, from the operations that performed them.

use crate::error::Error;
use crate::fact::{
    AddressableRange, Expected, InvalidCause, InvalidFailure, Reason, ShapeFailure, Utf8Subject,
    ValueShape,
};
use crate::ir::{ValClos, View};
use crate::shell::evaluator::{apply, expr};
use crate::shell::runtime::invalid;
use crate::shell::runtime::{Break, Mooring, Settled, Shell};

/// Steps `range` runs between cancellation polls: its per-step work is a
/// single push, which an unconditional poll would dominate.  The combinators
/// poll every element, since each already pays for an `apply`.
const INTERRUPT_POLL_CHUNK: usize = 1024;

/// Ceiling on `range`'s pre-sized `Vec` — a huge span must not ask
/// `with_capacity` for terabytes, which aborts the process rather than
/// erroring.  Past it the vector just grows.
const RANGE_INITIAL_CAP: usize = 1 << 16;

/// One element's application, preceded by the cancellation poll that the
/// combinators owe every element: a native `func` polls nowhere itself.
fn call(
    func: &ValClos,
    args: Vec<ValClos>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    shell.poll()?;
    apply(func, args, mooring, shell)
}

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

/// The prelude spelling (`let for = { |list fn| each $fn $list }`) a loop is
/// normally written in; either way the audit tree shows the real builtin
/// that ran, `each`.
pub(super) fn builtin_each(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let items = args[1].as_list("each")?;
    items
        .iter()
        .try_for_each(|item| call(&args[0], vec![item.into_owned()], mooring, shell).map(drop))?;
    Ok(ValClos::UNIT)
}

pub(super) fn builtin_map(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let items = args[1].as_list("map")?;
    let mapped = items
        .iter()
        .map(|item| call(&args[0], vec![item.into_owned()], mooring, shell))
        .collect::<Settled<Vec<_>>>()?;
    Ok(ValClos::list(mapped))
}

pub(super) fn builtin_filter(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let items = args[1].as_list("filter")?;
    let kept = items
        .iter()
        .filter_map(
            |item| match call(&args[0], vec![item.into_owned()], mooring, shell) {
                Ok(result) => match result.view() {
                    View::Bool(keep) => keep.then(|| Ok(item.into_owned())),
                    _ => Some(Err(result
                        .expected("filter", Expected::Shape(ValueShape::Bool))
                        .into())),
                },
                Err(e) => Some(Err(e)),
            },
        )
        .collect::<Settled<Vec<_>>>()?;
    Ok(ValClos::list(kept))
}

/// Sort `keyed` by its keys and return the values.  `sort_by` demands an
/// infallible comparator, so the first uncomparable pairing is parked in
/// `err` and surfaces once the sort has settled.
fn ordered_sort(mut keyed: Vec<(ValClos, ValClos)>, name: &str) -> Settled<ValClos> {
    let mut err: Option<Break> = None;
    keyed.sort_by(|(ka, _), (kb, _)| {
        ka.compare(kb, name).unwrap_or_else(|e| {
            err.get_or_insert(e);
            std::cmp::Ordering::Equal
        })
    });
    match err {
        Some(e) => Err(e),
        None => Ok(ValClos::list(keyed.into_iter().map(|(_, v)| v).collect())),
    }
}

pub(super) fn builtin_sort_by(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let items = args[1].as_list("sort-list-by")?;
    let keyed = items
        .iter()
        .map(|item| {
            let item = item.into_owned();
            Ok((call(&args[0], vec![item.clone()], mooring, shell)?, item))
        })
        .collect::<Settled<Vec<_>>>()?;
    ordered_sort(keyed, "sort-list-by")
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

pub(super) fn builtin_fold(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let func = &args[0];
    let mut acc = args[1].clone();
    let items = args[2].as_list("fold")?;
    for item in items.iter() {
        acc = call(func, vec![acc, item.into_owned()], mooring, shell)?;
    }
    Ok(acc)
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
        acc = call(func, vec![acc, ValClos::string(line)], mooring, shell)?;
    }
    Ok(acc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::ExitCode as _;

    /// Force a lambda literal to a `ValClos` so a combinator can be driven
    /// directly.
    fn lambda(mooring: &Mooring, shell: &mut Shell, src: &str) -> ValClos {
        let top = crate::compile::compile_and_typecheck(
            src,
            crate::test_helper::core_schemes(),
            crate::source::FileId::DUMMY,
            None,
            crate::typecheck::Unit::Script,
            &mut crate::compile::no_modules,
        )
        .expect("compile lambda");
        crate::shell::evaluator::run_phrases(
            &top,
            shell.env.clone(),
            crate::shell::evaluator::Mode::Session,
            mooring,
            shell,
        )
        .outcome
        .expect("lambda value")
    }

    fn ints(n: i64) -> ValClos {
        ValClos::list((0..n).map(ValClos::int).collect())
    }

    /// A native callback, of `rule`'s arity, that cancels the scope and
    /// answers `true`.  A native application polls nowhere, unlike a λ's β
    /// step, so only the combinator's own checkpoint can refuse the next
    /// element.
    fn cancelling(rule: crate::typecheck::builtins::TypeRule) -> ValClos {
        ValClos::builtin(std::sync::Arc::new(crate::builtin::BuiltinEntry::new(
            "cancel-home".into(),
            rule,
            "test callback",
            crate::builtin::BuiltinBody::Static(|_, mooring, _| {
                mooring
                    .home
                    .cancel(crate::process::CancelCause::Interrupted);
                Ok(ValClos::bool(true))
            }),
        )))
    }

    /// Drive `combinator` with a shell in `mooring`'s home scope.
    fn under_home(
        combinator: impl FnOnce(&Mooring, &mut Shell) -> Settled<ValClos>,
    ) -> Settled<ValClos> {
        let mut shell = crate::test_helper::core_shell();
        let m = Mooring::adrift();
        shell.scope = crate::process::Scope::clone(&m.home);
        combinator(&m, &mut shell)
    }

    #[test]
    fn unary_combinators_poll_cancellation_between_elements() {
        use crate::typecheck::builtins::scheme::length;
        type Combinator = fn(&[ValClos], &Mooring, &mut Shell) -> Settled<ValClos>;
        for (name, combinator) in [
            ("each", builtin_each as Combinator),
            ("map", builtin_map),
            ("filter", builtin_filter),
            ("sort-list-by", builtin_sort_by),
        ] {
            let err = under_home(|m, shell| combinator(&[cancelling(length), ints(2)], m, shell))
                .expect_err(name);
            assert_eq!(err.code(), 130, "{name}");
        }
    }

    #[test]
    fn fold_polls_cancellation_between_elements() {
        let func = cancelling(crate::typecheck::builtins::scheme::has);
        let err = under_home(|m, shell| builtin_fold(&[func, ValClos::int(0), ints(2)], m, shell))
            .expect_err("a cancelled scope must abort fold");
        assert_eq!(err.code(), 130);
    }

    /// Both lines arrive in one read, so the second comes from the buffer
    /// with no read to notice the cancellation.
    #[test]
    fn fold_lines_polls_cancellation_between_lines() {
        let func = cancelling(crate::typecheck::builtins::scheme::has);
        let err = under_home(|m, shell| {
            shell.io.stdin = crate::io::Source::Reader(
                crate::io::SourceReader::from_bytes(b"a\nb\n".to_vec()).expect("stdin pipe"),
            );
            builtin_fold_lines(&[func, ValClos::int(0)], m, shell)
        })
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
    fn filter_requires_a_boolean_predicate_result() {
        let mut shell = crate::test_helper::core_shell();
        let mooring = Mooring::adrift();
        let predicate = lambda(&mooring, &mut shell, "{ |x| $x }");
        let Err(Break::Error(error)) = builtin_filter(
            &[predicate, ValClos::list(vec![ValClos::int(1)])],
            &mooring,
            &mut shell,
        ) else {
            panic!("non-boolean predicate result")
        };
        assert_eq!(
            error.reason,
            ValClos::int(1)
                .expected("filter", Expected::Shape(ValueShape::Bool))
                .reason
        );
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
