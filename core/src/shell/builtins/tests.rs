//! Every builtin of `CORE_BUILTINS`, run on inhabitants of its declared
//! argument types, returns an inhabitant of its declared return type; and no
//! scheme pairs a grade with two value types.

use super::{BOUNDARY_BUILTINS, CORE_BUILTINS};
use crate::Break;
use crate::shell::runtime::{Mooring, Value, View};
use crate::test_helper::fresh_shell;
use crate::ty::{CompShape, GradeShape, Ix, Scheme, ValIx, ValShape};

/// Builtins that touch the filesystem, stdin, the terminal or a live handle,
/// or end the process.
const RESOURCE_BACKED: &[&str] = &[
    "glob",
    "glob-all",
    "list-dir",
    "file-info",
    "temp-dir",
    "temp-file",
    "source",
    "cwd",
    "fold-lines",
    "ask",
    "from-bytes",
    "from-string",
    "from-line",
    "from-lines",
    "await",
    "race",
    "cancel",
    "exit",
    "quit",
];

/// An inhabitant of a first-order type, or `None` for a type that needs a
/// closure, a live resource or a row.
fn inhabitant(scheme: &Scheme, id: ValIx) -> Option<Value> {
    Some(match &scheme[id].shape {
        ValShape::Unit => Value::UNIT,
        ValShape::Bool => Value::bool(true),
        ValShape::Int | ValShape::Free { .. } => Value::int(1),
        ValShape::Float => Value::float(crate::data::Finite::new(1.5).expect("finite")),
        ValShape::String => Value::string("ab"),
        ValShape::Bytes => Value::bytes(vec![1, 2]),
        ValShape::List(elem) => Value::list(vec![inhabitant(scheme, *elem)?; 2]),
        ValShape::Map(elem) => Value::map([("k".into(), inhabitant(scheme, *elem)?)]),
        _ => return None,
    })
}

fn inhabits(value: &Value, scheme: &Scheme, id: ValIx) -> bool {
    match (&scheme[id].shape, value.view()) {
        (ValShape::List(elem), View::List(items)) => {
            items.iter().all(|v| inhabits(v, scheme, *elem))
        }
        (ValShape::Map(elem), View::Map(m)) => m.iter().all(|(_, v)| inhabits(v, scheme, *elem)),
        (ValShape::Free { .. }, _)
        | (ValShape::Unit, View::Unit)
        | (ValShape::Bool, View::Bool(_))
        | (ValShape::Int, View::Int(_))
        | (ValShape::Float, View::Float(_))
        | (ValShape::String, View::String(_))
        | (ValShape::Bytes, View::Bytes(_))
        | (ValShape::Handle(..), View::Handle(_))
        | (ValShape::Record(_), View::Map(_))
        | (ValShape::Variant(_), View::Variant { .. }) => true,
        _ => false,
    }
}

#[test]
fn every_builtin_returns_an_inhabitant_of_its_return_type() {
    let mut shell = fresh_shell();
    for entry in CORE_BUILTINS {
        let name = entry.decl.name.as_ref();
        let scheme = entry.decl.scheme();
        let Some((params, end)) = scheme.spine() else {
            continue;
        };
        let CompShape::Return(_, ret) = scheme[end].shape else {
            continue;
        };
        let args: Option<Vec<_>> = params.iter().map(|&ty| inhabitant(scheme, ty)).collect();
        let Some(args) = args.filter(|_| !RESOURCE_BACKED.contains(&name)) else {
            continue;
        };
        match entry.run(&args, None, None, &Mooring::adrift(), &mut shell) {
            Ok(result) => assert!(
                inhabits(&result, scheme, ret),
                "`{name}` on {args:?} returned {result:?}, not a {:?}",
                scheme[ret].shape
            ),
            // An inhabitant may lie outside the builtin's domain.
            Err(Break::Error(_)) => {}
            Err(other) => panic!("`{name}` escaped: {other:?}"),
        }
    }
}

/// The grade invariant, declared: `F^w` is paired with `Unit` alone, and a
/// grade variable with one value type, so no instantiation can pair a
/// command grade with a value.
#[test]
fn every_scheme_pairs_a_grade_with_one_value_type() {
    let table = crate::Builtins::default().builtin_table();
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
