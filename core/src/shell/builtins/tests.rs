//! Registry-driven property test (rec. A9): *a reducer's returned value
//! inhabits its declared return type*.  Nothing else asserts that running
//! a reducer on inhabitants of its argument types yields an inhabitant of
//! its return type — the gap where a builtin's missing arms return the
//! wrong shape (B1), a builtin typed `Bool` but compares `to_string` (B2),
//! an arity-1 string builtin silently accepts zero args (B5), or `echo`'s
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
//! The roster is `CORE_BUILTINS`, the manifest's value half: a reducer taking
//! its arguments is what a generated inhabitant can be applied to.  The argv
//! half, `CORE_BASE_FRAMES`, is not swept here — each frame writes to a byte
//! channel no pure call supplies, which is the same reason `RESOURCE_BACKED`
//! exists — and is covered by `core/tests/integration/api/argv.rs`.

use super::{BOUNDARY_BUILTINS, CORE_BUILTINS};
use crate::Break;
use crate::ir::{VClosRef, ValClos, View};
use crate::shell::runtime::Mooring;
use crate::test_helper::fresh_shell;
use crate::ty::{GradeShape, Id, Scheme, Shape};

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
/// skipped).  `Shape::Free` is a polymorphic position — any value inhabits it,
/// so an integer stands in (every kind admits `Int`).
fn inhabitant(scheme: &Scheme, id: Id) -> Option<ValClos> {
    Some(match &scheme.nodes[id].shape {
        Shape::Unit => ValClos::UNIT,
        Shape::Bool => ValClos::bool(true),
        Shape::Int | Shape::Free { .. } => ValClos::int(1),
        Shape::Float => ValClos::float(crate::data::Finite::new(1.5).expect("finite")),
        Shape::String => ValClos::string("ab"),
        Shape::Bytes => ValClos::bytes(vec![1, 2]),
        Shape::List(elem) => {
            ValClos::list(vec![inhabitant(scheme, *elem)?, inhabitant(scheme, *elem)?])
        }
        Shape::Map(val) => {
            let pairs: Vec<(String, ValClos)> = vec![("k".into(), inhabitant(scheme, *val)?)];
            ValClos::map(pairs)
        }
        // Thunk / Handle / Record / Variant arguments need a constructed
        // closure or live resource; out of the pure-reducer fragment.
        _ => return None,
    })
}

/// Does `value` inhabit the declared return type?  A `Shape::Free` return is
/// polymorphic — any value inhabits it.
fn inhabits(value: VClosRef<'_>, scheme: &Scheme, id: Id) -> bool {
    match (&scheme.nodes[id].shape, value.view()) {
        (Shape::List(elem), View::List(items)) => items.iter().all(|v| inhabits(v, scheme, *elem)),
        (Shape::Map(val), View::Map(m)) => m.iter().all(|(_, v)| inhabits(v, scheme, *val)),
        (Shape::Free { .. }, _)
        | (Shape::Unit, View::Unit)
        | (Shape::Bool, View::Bool(_))
        | (Shape::Int, View::Int(_))
        // The checker promotes Int to Float at use sites; an Int result for
        // a Float position still inhabits it.
        | (Shape::Float, View::Float(_) | View::Int(_))
        | (Shape::String, View::String(_))
        | (Shape::Bytes, View::Bytes(_))
        | (Shape::Handle(..), View::Handle(_))
        // Record/Variant returns carry a row; a Map/Variant runtime value is
        // the honest first-order witness and the dedicated builtin tests
        // check the field shapes.
        | (Shape::Record(_), View::Map(_))
        | (Shape::Variant(_), View::Variant { .. }) => true,
        _ => false,
    }
}

/// Walk `Thunk(Fun(A₁, … Fun(Aₙ, Return(_, R))))` into `(args, ret)`.
/// Returns `None` for a scheme that is not a thunked function (e.g. a
/// `pure` value scheme), which the sweep ignores.
fn arg_and_return_types(scheme: &Scheme) -> Option<(Vec<Id>, Id)> {
    let Shape::Thunk(mut cur) = scheme.nodes[scheme.root].shape else {
        return None;
    };
    let mut args = Vec::new();
    loop {
        match scheme.nodes[cur].shape {
            Shape::Fun(param, body) => {
                args.push(param);
                cur = body;
            }
            Shape::Return(_, ret) => return Some((args, ret)),
            _ => return None,
        }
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
                inhabits(VClosRef::from(&result), scheme, ret_ty),
                "builtin `{name}` returned {result:?}, which does not inhabit its \
                 declared return type {:?} (args: {args:?})",
                scheme.nodes[ret_ty].shape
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

fn same_shape(scheme: &Scheme, a: Id, b: Id) -> bool {
    if a == b {
        return true;
    }
    match (&scheme.nodes[a].shape, &scheme.nodes[b].shape) {
        (Shape::Unit, Shape::Unit)
        | (Shape::Bytes, Shape::Bytes)
        | (Shape::Bool, Shape::Bool)
        | (Shape::Int, Shape::Int)
        | (Shape::Float, Shape::Float)
        | (Shape::String, Shape::String) => true,
        (Shape::List(x), Shape::List(y))
        | (Shape::Map(x), Shape::Map(y))
        | (Shape::Thunk(x), Shape::Thunk(y)) => same_shape(scheme, *x, *y),
        (Shape::Handle(g1, x), Shape::Handle(g2, y))
        | (Shape::Return(g1, x), Shape::Return(g2, y)) => g1 == g2 && same_shape(scheme, *x, *y),
        (Shape::Fun(a1, b1), Shape::Fun(a2, b2)) => {
            same_shape(scheme, *a1, *a2) && same_shape(scheme, *b1, *b2)
        }
        (Shape::Record(f1), Shape::Record(f2)) | (Shape::Variant(f1), Shape::Variant(f2)) => {
            f1.tail == f2.tail
                && f1.labels.len() == f2.labels.len()
                && f1
                    .labels
                    .iter()
                    .zip(&f2.labels)
                    .all(|((l1, x), (l2, y))| l1 == l2 && same_shape(scheme, *x, *y))
        }
        (
            Shape::Free {
                var: v1,
                kind: k1,
                weak: w1,
            },
            Shape::Free {
                var: v2,
                kind: k2,
                weak: w2,
            },
        ) => v1 == v2 && k1 == k2 && w1 == w2,
        (Shape::FreeComp { var: v1, weak: w1 }, Shape::FreeComp { var: v2, weak: w2 }) => {
            v1 == v2 && w1 == w2
        }
        _ => false,
    }
}

/// The grade invariant, declared: `F^w` is paired with `Unit` alone, and a
/// grade variable with one value type, so no instantiation can pair a
/// command grade with a value.
#[test]
fn every_scheme_pairs_a_grade_with_one_value_type() {
    let table = crate::HostSurface::default().builtin_table();
    let echo = table.get("echo").expect("the base frame `echo`");
    let rows = CORE_BUILTINS
        .iter()
        .chain(BOUNDARY_BUILTINS)
        .chain(std::iter::once(&echo));
    for entry in rows {
        let name = entry.decl.name.as_ref();
        let scheme = entry.decl.scheme();
        let mut paired: std::collections::HashMap<u32, Id> = std::collections::HashMap::new();
        for node in scheme.nodes.iter() {
            let (Shape::Return(grade, value) | Shape::Handle(grade, value)) = node.shape else {
                continue;
            };
            match grade {
                GradeShape::Output => assert_eq!(
                    scheme.nodes[value].shape,
                    Shape::Unit,
                    "{name}: a command produces `()`"
                ),
                GradeShape::Value => {}
                GradeShape::Free(g) => {
                    let first = *paired.entry(g).or_insert(value);
                    assert!(
                        same_shape(scheme, first, value),
                        "{name}: one grade variable, two value types"
                    );
                }
            }
        }
    }
}

#[test]
fn ordinary_builtin_backstops_are_typed_and_keep_operations() {
    use crate::fact::{ArithmeticFailure, EvalFailure, InvalidCause, Reason};
    let invalid = |result: crate::shell::runtime::Settled<ValClos>, operation: &str| {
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
            super::math::builtin_floor as fn(&[ValClos]) -> crate::shell::runtime::Settled<ValClos>,
            "floor",
        ),
        (super::math::builtin_ceil, "ceil"),
        (super::math::builtin_trunc, "trunc"),
    ] {
        assert!(matches!(
            invalid(builtin(&[ValClos::int(1)]), name).cause,
            InvalidCause::Shape(_)
        ));
        let value = crate::data::Finite::new(f64::MAX).unwrap();
        assert_eq!(
            invalid(builtin(&[ValClos::float(value)]), name).cause,
            InvalidCause::IntegerRange(value)
        );
    }
    for args in [
        [
            ValClos::float(crate::data::Finite::from(1_i64)),
            ValClos::string("2"),
        ],
        [
            ValClos::float(crate::data::Finite::from(1_i64)),
            ValClos::int(309),
        ],
    ] {
        let failure = invalid(super::math::builtin_round(&args), "round");
        assert!(matches!(
            failure.cause,
            InvalidCause::Shape(_) | InvalidCause::Range(_)
        ));
    }
    assert!(
        matches!(super::math::builtin_round(&[ValClos::float(crate::data::Finite::new(f64::MAX).unwrap()), ValClos::int(308)]),
        Err(Break::Error(crate::Error { reason: Reason::Evaluation(f), .. })) if matches!(*f, EvalFailure::Arithmetic(ArithmeticFailure::RoundUnrepresentable(_))))
    );
    assert!(matches!(
        invalid(
            super::collections::builtin_nth(&[ValClos::int(-1), ValClos::list(vec![])]),
            "nth"
        )
        .cause,
        InvalidCause::Range(_)
    ));
    assert!(matches!(
        invalid(
            super::collections::builtin_range(
                &[ValClos::int(i64::MIN), ValClos::int(i64::MAX)],
                &shell
            ),
            "range"
        )
        .cause,
        InvalidCause::AddressableRange(_)
    ));
    for arg in [ValClos::string(""), ValClos::int(1)] {
        let _ = invalid(super::shell::builtin_chdir(&[arg], &mut shell), "cd");
    }
}

#[test]
fn byte_list_validation_keeps_the_element_path() {
    use crate::fact::{DataStep, InvalidCause, Reason};
    for (item, range) in [(ValClos::int(256), true), (ValClos::string("1"), false)] {
        let Err(Break::Error(error)) =
            super::util::as_byte_list(&ValClos::list(vec![ValClos::int(0), item]), "ints-to-bytes")
        else {
            panic!("invalid byte")
        };
        let Reason::Invalid(failure) = error.reason else {
            panic!("invalid input")
        };
        assert_eq!(failure.path, vec![DataStep::Index(1usize.into())]);
        assert_eq!(matches!(failure.cause, InvalidCause::Range(_)), range);
    }
}
