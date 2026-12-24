//! Destructuring: match a runtime [`Value`] against a compiled [`Pattern`].
//! Pure and all-or-nothing: [`destructure`] collects every binding first, so a
//! pattern that fails partway — `let [[p],[q,r]] = [[1],[2]]` — binds nothing.

use super::expr::field;
use crate::fact::{CountRule, EvalFailure, Reason, ValueShape};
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
                return Err(value.expected("pattern", ValueShape::List).into());
            };
            // List length is checked at run time.
            let (expected, got) = (elems.len().into(), items.len().into());
            let expected = if rest.is_some() {
                CountRule::AtLeast(expected)
            } else {
                CountRule::Exactly(expected)
            };
            if !expected.admits(got) {
                let failure = EvalFailure::PatternLength { expected, got };
                return Err(Error::new(Reason::Evaluation(Box::new(failure))).into());
            }
            for (pattern, item) in elems.iter().zip(items.iter()) {
                stage(pattern, item, staged)?;
            }
            if let Some(name) = rest {
                staged.push((name.clone(), items.suffix(elems.len())));
            }
            Ok(())
        }
        Pattern::Record(entries) => {
            value.as_map("pattern")?;
            for entry in entries {
                stage(&entry.pattern, &field(value, &entry.key)?, staged)?;
            }
            Ok(())
        }
    }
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
