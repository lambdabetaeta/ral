//! List primitives and the buffered stdin fold. List combinators live in the prelude.

use crate::error::Error;
use crate::fact::InvalidCause;
use crate::shell::evaluator::{apply, expr};
use crate::shell::runtime::{Mooring, Settled, Shell, Value};

/// `range` pays one poll per chunk: a poll would dominate a single push.
const INTERRUPT_POLL_CHUNK: usize = 1024;

/// The longest list `range` builds, about 0.7 GB.
const RANGE_LIMIT: usize = 10_000_000;

/// `nth i xs`: the position read, at a position computed at run time.
pub(super) fn builtin_nth(args: &[Value]) -> Settled<Value> {
    let n = super::strings::as_index(&args[0], "index", "nth")?;
    Ok(expr::position(&args[1], n)?)
}

/// Counts elements without inspecting their shapes.
pub(super) fn builtin_length(args: &[Value]) -> Settled<Value> {
    let n = args[0].as_list("length")?.len();
    #[allow(
        clippy::cast_possible_wrap,
        reason = "n is an in-memory element count; a live list cannot exceed i64::MAX"
    )]
    Ok(Value::int(n as i64))
}

/// `x == head` for some element, stopping at the first; refuses what `==` refuses.
pub(super) fn builtin_elem(args: &[Value]) -> Settled<Value> {
    for head in args[1].as_list("elem")?.iter() {
        if head.equals(&args[0])? {
            return Ok(Value::bool(true));
        }
    }
    Ok(Value::bool(false))
}

pub(super) fn builtin_sort_indices(args: &[Value]) -> Settled<Value> {
    let keys = args[0].as_list("sort-indices")?;
    // Every key a number before any is compared: `sort_by` wants a total order.
    keys.iter()
        .try_for_each(|k| k.compare(k, "sort-indices").map(drop))?;
    let mut keyed: Vec<_> = keys.iter().zip(0..).collect();
    keyed.sort_by(|(a, _), (b, _)| a.compare(b, "sort-indices").expect("two numbers"));
    let indices = keyed.into_iter().map(|(_, i)| Value::int(i)).collect();
    Ok(Value::list(indices))
}

pub(super) fn builtin_range(args: &[Value], shell: &Shell) -> Settled<Value> {
    let start = args[0].expect_int("range")?;
    let end = args[1].expect_int("range")?;
    let span = if end > start { end.abs_diff(start) } else { 0 };
    let Some(count) = usize::try_from(span).ok().filter(|&n| n <= RANGE_LIMIT) else {
        let limit = RANGE_LIMIT.into();
        let cause = InvalidCause::RangeTooLong { start, end, limit };
        return Err(Error::invalid("range", cause).into());
    };
    let mut out = Vec::with_capacity(count);
    for i in start..end {
        out.push(Value::int(i));
        if out.len().is_multiple_of(INTERRUPT_POLL_CHUNK) {
            shell.poll()?;
        }
    }
    Ok(Value::list(out))
}

/// `fold` fed by the byte channel: one line at a time, no list in hand.
pub(super) fn builtin_fold_lines(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let func = &args[0];
    let mut acc = args[1].clone();
    for line in super::util::stdin_lines("fold-lines", shell)? {
        let line = line?;
        // A buffered line yields without an I/O wait; poll before allocating or applying.
        shell.poll()?;
        acc = apply(func, vec![acc, Value::string(line)], mooring, shell)?;
    }
    Ok(acc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::ExitCode as _;
    use crate::fact::Reason;
    use crate::shell::runtime::Break;

    /// A hook's arguments are unchecked, so the keys may be anything.
    #[test]
    fn sort_indices_refuses_a_key_that_is_no_number_wherever_it_is() {
        let text = || Value::string("x");
        let mixed = (0..40).rev().map(Value::int).chain([text(), Value::int(0)]);
        for keys in [
            Value::list(vec![text()]),
            Value::list(mixed.collect::<Vec<_>>()),
        ] {
            assert!(
                builtin_sort_indices(std::slice::from_ref(&keys)).is_err(),
                "{keys}"
            );
        }
    }

    /// A hook's arguments are unchecked: as with `==`, a block is refused
    /// only if reached before a match.
    #[test]
    fn elem_stops_at_the_first_match() {
        let block = Value::builtin(std::sync::Arc::new(crate::builtin::BuiltinEntry::new(
            "block".into(),
            crate::typecheck::builtins::scheme::length,
            "test block",
            crate::builtin::BuiltinBody::Static(|args, _, _| Ok(args[0].clone())),
        )));
        let elem = |items| builtin_elem(&[Value::int(1), Value::list(items)]);
        let found = elem(vec![Value::int(1), block.clone()]);
        assert_eq!(found.unwrap(), Value::bool(true));
        assert!(elem(vec![block, Value::int(1)]).is_err());
    }

    #[test]
    fn sort_indices_is_stable_and_orders_mixed_numbers_exactly() {
        let float = Value::float(crate::data::Finite::new(9_007_199_254_740_992.0).unwrap());
        let keys = [
            Value::int(9_007_199_254_740_993),
            float,
            Value::int(1),
            Value::int(1),
        ];
        let sorted = builtin_sort_indices(&[Value::list(keys.to_vec())]).unwrap();
        assert_eq!(sorted, Value::list([2, 3, 1, 0].map(Value::int).to_vec()));
    }

    /// Both lines arrive in one read, so the second comes from the buffer
    /// with no read to notice the cancellation.
    #[test]
    fn fold_lines_polls_cancellation_between_lines() {
        let func = Value::builtin(std::sync::Arc::new(crate::builtin::BuiltinEntry::new(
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
        shell.control_mut().scope = crate::process::Scope::clone(&m.home);
        shell.control_mut().io_mut().stdin = crate::io::Source::Reader(std::sync::Arc::new(
            crate::io::SourceReader::from_bytes(b"a\nb\n".to_vec()).expect("stdin pipe"),
        ));
        let err = builtin_fold_lines(&[func, Value::string("")], &m, &mut shell)
            .expect_err("a cancelled scope must abort fold-lines");
        assert_eq!(err.code(), 130);
    }

    /// A range polls once a chunk, so a short one pays no poll.
    #[test]
    fn range_polls_past_a_chunk_and_not_before() {
        let mut shell = crate::test_helper::core_shell();
        let home = Mooring::adrift().home;
        home.cancel(crate::process::CancelCause::Interrupted);
        shell.control_mut().scope = crate::process::Scope::clone(&home);
        let range = |end| builtin_range(&[Value::int(0), Value::int(end)], &shell);
        assert_eq!(range(4096).unwrap_err().code(), 130);
        assert_eq!(range(10).unwrap().as_list("range").unwrap().len(), 10);
    }

    #[test]
    fn range_refuses_a_span_past_its_limit() {
        let shell = crate::test_helper::core_shell();
        let past = i64::try_from(RANGE_LIMIT).unwrap() + 1;
        for (start, end) in [(0, past), (i64::MIN, i64::MAX)] {
            let err = builtin_range(&[Value::int(start), Value::int(end)], &shell).unwrap_err();
            assert!(
                matches!(&err, Break::Error(e) if matches!(&e.reason, Reason::Invalid(f)
                    if matches!(f.detail.cause, InvalidCause::RangeTooLong { .. }))),
                "{err:?}"
            );
        }
    }
}
