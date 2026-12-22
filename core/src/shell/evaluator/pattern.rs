//! Destructuring: match a runtime [`Value`] against a compiled [`Pattern`].
//! Pure and all-or-nothing: [`destructure`] collects every binding first, so a
//! pattern that fails partway — `let [[p],[q,r]] = [[1],[2]]` — binds nothing.

use crate::fact::{CountRule, EvalFailure, Expected, KeyOrField, Reason, ValueShape};
use crate::shell::runtime::{Binding, Env, Error, Settled, Value, View};
use crate::syntax::{Name, Pattern};

/// The `(name, value)` pairs `pattern` binds in `value`, in pattern order.
///
/// # Errors
/// The shape mismatches [`stage`] reports.
pub(crate) fn destructure(pattern: &Pattern, value: &Value) -> Settled<Vec<(Name, Value)>> {
    let mut staged = Vec::new();
    stage(pattern, value, &mut staged)?;
    Ok(staged)
}

/// `env` extended by what `pattern` binds in `value`, each name scheme-less.
///
/// # Errors
/// The shape mismatches [`destructure`] reports.
pub(crate) fn bind(pattern: &Pattern, value: &Value, mut env: Env) -> Settled<Env> {
    env.extend(
        destructure(pattern, value)?
            .into_iter()
            .map(|(name, value)| {
                (
                    name,
                    Binding {
                        value,
                        scheme: None,
                    },
                )
            }),
    );
    Ok(env)
}

/// Recursive worker for [`destructure`]: pushes each binding onto `staged`.
fn stage(pattern: &Pattern, value: &Value, staged: &mut Vec<(Name, Value)>) -> Settled<()> {
    match pattern {
        Pattern::Wildcard => Ok(()),
        Pattern::Name(name) => {
            debug_assert!(
                crate::syntax::ast::WordLiteral::classify(name).is_none(),
                "parser guarantees a binding name is never a word literal",
            );
            staged.push((name.clone(), value.clone()));
            Ok(())
        }
        Pattern::List { elems, rest } => {
            let View::List(items) = value.view() else {
                return Err(value
                    .expected("pattern", Expected::Shape(ValueShape::List))
                    .into());
            };
            // List length is checked at run time.
            if elems.len() > items.len() {
                return Err(length_failure(elems.len(), items.len(), rest.is_some()).into());
            }
            // A pattern with no `...rest` requires an exact length.
            if rest.is_none() && items.len() > elems.len() {
                return Err(length_failure(elems.len(), items.len(), false).into());
            }
            for (i, pat) in elems.iter().enumerate() {
                let item = items
                    .get(i)
                    .expect("checked above: elems.len() <= items.len()");
                stage(pat, item, staged)?;
            }
            if let Some(name) = rest {
                staged.push((name.clone(), items.suffix(elems.len())));
            }
            Ok(())
        }
        Pattern::Record(entries) => {
            let View::Map(m) = value.view() else {
                return Err(value
                    .expected("pattern", Expected::Shape(ValueShape::Map))
                    .into());
            };
            for entry in entries {
                let key_label = &entry.key;
                let Some(val) = m.get(key_label) else {
                    return Err(Error::new(Reason::Evaluation(Box::new(
                        EvalFailure::MissingEntry {
                            kind: KeyOrField::Field,
                            key: key_label.clone(),
                            available: m.keys().map(str::to_owned).collect(),
                        },
                    )))
                    .into());
                };
                stage(&entry.pattern, val, staged)?;
            }
            Ok(())
        }
    }
}

fn length_failure(expected: usize, got: usize, rest: bool) -> Error {
    Error::new(Reason::Evaluation(Box::new(EvalFailure::PatternLength {
        expected: if rest {
            CountRule::AtLeast(expected.into())
        } else {
            CountRule::Exactly(expected.into())
        },
        got: got.into(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::Break;

    /// `Ty::List` carries no length, so the checker cannot catch these.
    #[test]
    fn a_list_pattern_wants_its_length_or_at_least_it_with_a_rest() {
        let bound = |rest: Option<&str>, length: i64| {
            let pattern = Pattern::List {
                elems: ["a", "b"].map(|n| Pattern::Name(n.into())).into(),
                rest: rest.map(Into::into),
            };
            let value = Value::list((0..length).map(Value::int).collect());
            destructure(&pattern, &value).map(|bound| bound.len())
        };
        assert_eq!(
            (bound(None, 2).unwrap(), bound(Some("r"), 3).unwrap()),
            (2, 3)
        );
        for (rest, length, expected) in [
            (None, 1, CountRule::Exactly(2usize.into())),
            (None, 3, CountRule::Exactly(2usize.into())),
            (Some("r"), 1, CountRule::AtLeast(2usize.into())),
        ] {
            let Err(Break::Error(refused)) = bound(rest, length) else {
                panic!("{length} for 2, rest {rest:?}")
            };
            let got = usize::try_from(length).unwrap().into();
            let why = EvalFailure::PatternLength { expected, got };
            assert_eq!(refused.reason, Reason::Evaluation(Box::new(why)));
        }
    }
}
