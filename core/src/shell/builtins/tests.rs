//! Registry-driven property test: *a reducer's returned value
//! inhabits its declared return type*.  Nothing else asserts that running
//! a reducer on inhabitants of its argument types yields an inhabitant of
//! its return type — the gap where a builtin's missing arms return the
//! wrong shape, a builtin typed `Bool` but compares `to_string`,
//! an arity-1 string builtin silently accepts zero args, or `echo`'s
//! String-vs-Unit reconciliation goes wrong would hide.
//!
//! Runtime values are first-order, so inhabitation is a direct structural
//! match.  For every builtin whose argument and return types are drawn from
//! the inhabitable first-order fragment, we generate argument inhabitants,
//! run the reducer, and assert the result inhabits the declared return
//! type.  Polymorphic positions (`Ty::Var`) accept any value.  Builtins
//! that need live resources (filesystem, stdin, spawned handles, a host
//! event sink) cannot be swept by a pure reducer call and are listed in
//! `RESOURCE_BACKED` with their reason.
//!
//! `CORE_BUILTINS` is the manifest's value half: a reducer taking
//! its arguments is what a generated inhabitant can be applied to.  The argv
//! half, `CORE_ARGV_BUILTINS`, is not swept here — each argv builtin writes to a byte
//! channel no pure call supplies, which is the same reason `RESOURCE_BACKED`
//! exists — and is covered by `core/tests/integration/api/argv.rs`.

use super::{BOUNDARY_BUILTINS, CORE_BUILTINS};
use crate::Break;
use crate::shell::runtime::{Mooring, Value, View};
use crate::test_helper::fresh_shell;
use crate::ty::{CompShape, GradeShape, Ix, Scheme, ValIx, ValShape};

/// Builtins whose reducer reaches a resource a bare in-test call cannot
/// satisfy, so the registry sweep cannot run them.  Each is exercised by
/// dedicated tests elsewhere; the reason is recorded so the list stays
/// honest rather than a silent escape hatch.
const RESOURCE_BACKED: &[(&str, &str)] = &[
    ("glob", "touches the filesystem"),
    ("list-dir", "touches the filesystem"),
    ("file-info", "touches the filesystem"),
    ("temp-dir", "creates a filesystem object"),
    ("temp-file", "creates a filesystem object"),
    ("source", "reads and evaluates a file"),
    ("cwd", "reads the shell's logical cwd"),
    ("fold-lines", "drains stdin"),
    ("ask", "reads the controlling terminal"),
    ("from-bytes", "reads the byte channel"),
    ("from-string", "reads the byte channel"),
    ("from-line", "reads the byte channel"),
    ("from-lines", "reads the byte channel"),
    ("await", "needs a live Handle"),
    ("race", "needs live Handles"),
    ("cancel", "needs a live Handle"),
    ("exit", "raises a process-exit escape"),
    ("quit", "raises a process-exit escape"),
];

/// A representative inhabitant of a concrete first-order type, or `None`
/// for a type the generator does not synthesise (the whole builtin is then
/// skipped).  `ValShape::Free` is a polymorphic position — any value inhabits
/// it, so an integer stands in (every kind admits `Int`).
fn inhabitant(scheme: &Scheme, id: ValIx) -> Option<Value> {
    Some(match &scheme[id].shape {
        ValShape::Unit => Value::UNIT,
        ValShape::Bool => Value::bool(true),
        ValShape::Int | ValShape::Free { .. } => Value::int(1),
        ValShape::Float => Value::float(crate::data::Finite::new(1.5).expect("finite")),
        ValShape::String => Value::string("ab"),
        ValShape::Bytes => Value::bytes(vec![1, 2]),
        ValShape::List(elem) => {
            Value::list(vec![inhabitant(scheme, *elem)?, inhabitant(scheme, *elem)?])
        }
        ValShape::Map(val) => {
            let pairs: Vec<(String, Value)> = vec![("k".into(), inhabitant(scheme, *val)?)];
            Value::map(pairs)
        }
        // Thunk / Handle / Record / Variant arguments need a constructed
        // closure or live resource; out of the pure-reducer fragment.
        _ => return None,
    })
}

/// Does `value` inhabit the declared return type?  A `ValShape::Free` return
/// is polymorphic — any value inhabits it.
fn inhabits(value: &Value, scheme: &Scheme, id: ValIx) -> bool {
    match (&scheme[id].shape, value.view()) {
        (ValShape::List(elem), View::List(items)) => {
            items.iter().all(|v| inhabits(v, scheme, *elem))
        }
        (ValShape::Map(val), View::Map(m)) => m.iter().all(|(_, v)| inhabits(v, scheme, *val)),
        (ValShape::Free { .. }, _)
        | (ValShape::Unit, View::Unit)
        | (ValShape::Bool, View::Bool(_))
        | (ValShape::Int, View::Int(_))
        // The checker promotes Int to Float at use sites; an Int result for
        // a Float position still inhabits it.
        | (ValShape::Float, View::Float(_) | View::Int(_))
        | (ValShape::String, View::String(_))
        | (ValShape::Bytes, View::Bytes(_))
        | (ValShape::Handle(..), View::Handle(_))
        // Record/Variant returns carry a row; a Map/Variant runtime value is
        // the honest first-order witness and the dedicated builtin tests
        // check the field shapes.
        | (ValShape::Record(_), View::Map(_))
        | (ValShape::Variant(_), View::Variant { .. }) => true,
        _ => false,
    }
}

/// Walk `Thunk(Fun(A₁, … Fun(Aₙ, Return(_, R))))` into `(args, ret)`.
/// Returns `None` for a scheme that is not a thunked function (e.g. a
/// `pure` value scheme), which the sweep ignores.
fn arg_and_return_types(scheme: &Scheme) -> Option<(Vec<ValIx>, ValIx)> {
    let (args, end) = scheme.spine()?;
    match scheme[end].shape {
        CompShape::Return(_, ret) => Some((args, ret)),
        CompShape::Fun(..) | CompShape::Free { .. } => None,
    }
}

#[test]
fn every_scheme_reducer_inhabits_its_return_type() {
    for entry in CORE_BUILTINS {
        let name = entry.decl.name.as_ref();
        if RESOURCE_BACKED.iter().any(|(n, _)| *n == name) {
            continue;
        }

        // Quantified positions are treated as polymorphic (any-value).
        let scheme = entry.decl.scheme();
        let Some((arg_tys, ret_ty)) = arg_and_return_types(scheme) else {
            continue;
        };
        let Some(args) = arg_tys
            .iter()
            .map(|&ty| inhabitant(scheme, ty))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };

        let mut shell = fresh_shell();
        match entry.run(&args, &Mooring::adrift(), &mut shell) {
            Ok(result) => assert!(
                inhabits(&result, scheme, ret_ty),
                "builtin `{name}` returned {result:?}, which does not inhabit its \
                 declared return type {:?} (args: {args:?})",
                scheme[ret_ty].shape
            ),
            // A reducer is free to reject a particular inhabitant (e.g. a
            // regex builtin handed a non-pattern); a typed error is not a
            // type-inhabitation failure.  An `Escape` would be — the sweep
            // covers no exiting builtins.
            Err(Break::Error(_)) => {}
            Err(other) => panic!("builtin `{name}` escaped under the sweep: {other:?}"),
        }
    }
}

/// The grade invariant, declared: `F^w` is paired with `Unit` alone, and a
/// grade variable with one value type, so no instantiation can pair a
/// command grade with a value.
#[test]
fn every_scheme_pairs_a_grade_with_one_value_type() {
    let table = crate::HostSurface::default().builtin_table();
    let echo = table.get("echo").expect("the argv builtin `echo`");
    let rows = CORE_BUILTINS
        .iter()
        .chain(BOUNDARY_BUILTINS)
        .chain(std::iter::once(&echo));
    for entry in rows {
        let name = entry.decl.name.as_ref();
        let scheme = entry.decl.scheme();
        let mut paired: std::collections::HashMap<u32, ValIx> = std::collections::HashMap::new();
        let vals = scheme.vals().iter().filter_map(|node| match node.shape {
            ValShape::Handle(grade, value) => Some((grade, value)),
            _ => None,
        });
        let comps = scheme.comps().iter().filter_map(|node| match node.shape {
            CompShape::Return(grade, value) => Some((grade, value)),
            CompShape::Fun(..) | CompShape::Free { .. } => None,
        });
        for (grade, value) in vals.chain(comps) {
            match grade {
                GradeShape::Output => assert_eq!(
                    scheme[value].shape,
                    ValShape::Unit,
                    "{name}: a command produces `()`"
                ),
                GradeShape::Value => {}
                GradeShape::Free(var) => {
                    let first = *paired.entry(var).or_insert(value);
                    assert!(
                        scheme.bisimilar(Ix::Val(first), Ix::Val(value)),
                        "{name}: one grade variable, two value types"
                    );
                }
            }
        }
    }
}

#[test]
fn ordinary_builtin_backstops_are_typed_and_keep_operations() {
    use crate::fact::{ArithmeticFailure, DecodeCause, EvalFailure, InvalidCause, Reason};
    let invalid = |result: crate::shell::runtime::Settled<Value>, operation: &str| {
        let Err(Break::Error(error)) = result else {
            panic!("expected refusal for {operation}")
        };
        let Reason::Invalid(failure) = error.reason else {
            panic!("invalid input for {operation}")
        };
        assert_eq!(failure.operation, operation);
        *failure
    };
    let mut shell = fresh_shell();
    for (builtin, name) in [
        (
            super::math::builtin_floor as fn(&[Value]) -> crate::shell::runtime::Settled<Value>,
            "floor",
        ),
        (super::math::builtin_ceil, "ceil"),
        (super::math::builtin_trunc, "trunc"),
    ] {
        assert!(matches!(
            invalid(builtin(&[Value::int(1)]), name).located.cause,
            InvalidCause::Decode(DecodeCause::Shape { .. })
        ));
        let value = crate::data::Finite::new(f64::MAX).unwrap();
        assert_eq!(
            invalid(builtin(&[Value::float(value)]), name).located.cause,
            InvalidCause::IntegerRange(value)
        );
    }
    for args in [
        [
            Value::float(crate::data::Finite::from(1_i64)),
            Value::string("2"),
        ],
        [
            Value::float(crate::data::Finite::from(1_i64)),
            Value::int(309),
        ],
    ] {
        let failure = invalid(super::math::builtin_round(&args), "round");
        assert!(matches!(
            failure.located.cause,
            InvalidCause::Decode(DecodeCause::Shape { .. }) | InvalidCause::Range { .. }
        ));
    }
    assert!(
        matches!(super::math::builtin_round(&[Value::float(crate::data::Finite::new(f64::MAX).unwrap()), Value::int(308)]),
        Err(Break::Error(crate::Error { reason: Reason::Evaluation(f), .. })) if matches!(*f, EvalFailure::Arithmetic(ArithmeticFailure::RoundUnrepresentable { .. })))
    );
    assert!(matches!(
        invalid(
            super::collections::builtin_nth(&[Value::int(-1), Value::list(vec![])]),
            "nth"
        )
        .located
        .cause,
        InvalidCause::Range { .. }
    ));
    assert!(matches!(
        invalid(
            super::collections::builtin_range(
                &[Value::int(i64::MIN), Value::int(i64::MAX)],
                &shell
            ),
            "range"
        )
        .located
        .cause,
        InvalidCause::AddressableRange { .. }
    ));
    for arg in [Value::string(""), Value::int(1)] {
        let _ = invalid(super::shell::builtin_chdir(&[arg], &mut shell), "cd");
    }
}

#[test]
fn byte_list_validation_keeps_the_element_path() {
    use crate::fact::{InvalidCause, Projection, Reason};
    for (item, range) in [(Value::int(256), true), (Value::string("1"), false)] {
        let Err(Break::Error(error)) =
            super::util::as_byte_list(&Value::list(vec![Value::int(0), item]), "ints-to-bytes")
        else {
            panic!("invalid byte")
        };
        let Reason::Invalid(failure) = error.reason else {
            panic!("invalid input")
        };
        assert_eq!(failure.located.path, vec![Projection::Index(1usize.into())]);
        assert_eq!(
            matches!(failure.located.cause, InvalidCause::Range { .. }),
            range
        );
    }
}
