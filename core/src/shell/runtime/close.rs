//! Denotation of value syntax `⟦V⟧_{ρ,Σ}` into evaluated [`Value`]s.

use super::signature::{Signature, lookup};
use super::{Env, Error, Value};
use crate::fact::{EvalFailure, Reason};
use crate::ir::{Argv, FieldMap, Val, ValListElem};
use std::sync::Arc;

impl Value {
    /// Denote `val` under `(env, sig)` by direct recursion (nesting is bounded by the parser).
    pub(crate) fn close(val: &Val, env: &Env, sig: &Signature) -> Result<Self, Error> {
        match val {
            Val::Unit => Ok(Self::UNIT),
            Val::Bool(b) => Ok(Self::bool(*b)),
            Val::Int(n) => Ok(Self::int(*n)),
            Val::Float(f) => Ok(Self::float(*f)),
            Val::String(s) => Ok(Self::string(s.clone())),
            Val::Variable(name) => lookup(name, env, sig)
                .cloned()
                .ok_or_else(|| missing(name, env, sig)),
            Val::Thunk(node) => Ok(Self::thunk_node(Arc::clone(node), env)),
            Val::List(elems) => {
                let items = elems
                    .iter()
                    .map(|elem| Self::close(&elem.item, env, sig))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Self::list(items))
            }
            Val::Record(node) | Val::Map(node) => {
                let mut entries = imbl::OrdMap::new();
                for (key, elem) in node.shape().entries() {
                    entries.insert(key.clone(), Self::close(&elem.item, env, sig)?);
                }
                Ok(Self::from_map(entries))
            }
            Val::Variant { label, payload } => {
                let payload = Self::close(payload, env, sig)?;
                Ok(Self::variant(label.clone(), Some(payload)))
            }
        }
    }

    /// Close each argument; a spread contributes its list's elements.
    pub(crate) fn close_argv(argv: &Argv, env: &Env, sig: &Signature) -> Result<Vec<Self>, Error> {
        let mut out = Vec::with_capacity(argv.len());
        for elem in argv {
            match elem {
                ValListElem::Single(v) => out.push(Self::close(&v.item, env, sig)?),
                ValListElem::Spread(v) => {
                    let value = Self::close(&v.item, env, sig)?;
                    out.extend(value.as_list("spread")?.iter().cloned());
                }
            }
        }
        Ok(out)
    }
}

fn missing(name: &str, env: &Env, sig: &Signature) -> Error {
    let hint = match name {
        "STATUS" => None,
        _ => crate::typecheck::hyphen_boundary(name, |p| lookup(p, env, sig).is_some())
            .map(crate::typecheck::hyphen_boundary_hint),
    };
    let error = Error::new(Reason::Evaluation(Box::new(EvalFailure::MissingBinding(
        name.to_string(),
    ))));
    match hint {
        Some(hint) => error.with_hint(hint),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::{BuiltinBody, BuiltinEntry};
    use crate::io::terminal::{InteractiveMode, TerminalState};
    use crate::ir::{CompKind, Node};
    use crate::shell::runtime::{Binding, View, captured};
    use crate::source::Spanned;
    use std::borrow::Cow;
    use std::collections::BTreeMap;

    fn names(names: &[&str]) -> Val {
        Val::List(
            names
                .iter()
                .map(|name| Spanned::synthetic(Val::Variable((*name).into())))
                .collect(),
        )
    }

    fn first(value: &Value) -> Option<&Value> {
        let View::List(items) = value.view() else {
            panic!("a list")
        };
        items.get(0)
    }

    #[test]
    fn terminal_records_match_their_closed_scheme_in_every_mode() {
        let scheme = TerminalState::scheme();
        let mut u = crate::typecheck::Unifier::new();
        let scheme_id = u.import_scheme(&scheme);
        let id = u.instantiate(scheme_id);
        let site = u.snapshot_site(id, crate::ty::UnitId::fresh());
        for (mode, text) in [
            (InteractiveMode::Auto, "auto"),
            (InteractiveMode::Minimal, "minimal"),
            (InteractiveMode::Full, "full"),
        ] {
            let terminal = TerminalState {
                mode,
                ..TerminalState::default()
            };
            let value = Value::from(terminal.record());
            site.admit(&value, &crate::ty::Fixings::default())
                .expect("TERMINAL matches its scheme");
            let View::Map(fields) = value.view() else {
                panic!("a record")
            };
            assert_eq!(fields.get("mode"), Some(&Value::string(text)));
        }
    }

    #[test]
    fn a_literal_naming_signature_names_evaluates_to_their_values() {
        let shell = crate::test_helper::core_shell();
        let mut sig = shell.sig().clone();
        sig.install_prelude(Arc::new(
            std::iter::once((
                "k".into(),
                Binding {
                    value: Value::int(7),
                    scheme: None,
                },
            ))
            .collect(),
        ));
        let value = Value::close(&names(&["k", "has", "true"]), &Env::EMPTY, &sig).unwrap();
        let View::List(items) = value.view() else {
            panic!("a list")
        };
        assert_eq!(first(&value), Some(&Value::int(7)));
        assert!(matches!(
            items.get(1).map(Value::view),
            Some(View::Builtin { entry, supplied }) if entry.decl.name == "has" && supplied.is_empty()
        ));
        assert_eq!(items.get(2), Some(&Value::bool(true)));
    }

    #[test]
    fn a_projected_closure_retains_only_what_its_own_body_mentions() {
        let huge_entry = Arc::new(BuiltinEntry::new(
            Cow::Borrowed("huge"),
            |_| {
                crate::typecheck::builtins::thunk(crate::typecheck::builtins::pure(
                    crate::ty::Ty::unit(),
                ))
            },
            "test-only",
            BuiltinBody::Static(|_, _, _| Ok(Value::UNIT)),
        ));
        let weak = Arc::downgrade(&huge_entry);

        let mut env = Env::EMPTY;
        env.bind(
            "tiny".into(),
            Binding {
                value: Value::int(1),
                scheme: None,
            },
        );
        env.bind(
            "huge".into(),
            Binding {
                value: Value::builtin(huge_entry),
                scheme: None,
            },
        );

        let body = Arc::new(Spanned::synthetic(CompKind::Return(Val::Variable(
            "tiny".into(),
        ))));
        let literal = Val::Record(Node::new(BTreeMap::from([
            ("f".into(), Spanned::synthetic(Val::Thunk(Node::new(body)))),
            (
                "blob".into(),
                Spanned::synthetic(Val::Variable("huge".into())),
            ),
        ])));

        let record = Value::close(&literal, &env, &Signature::default()).unwrap();
        drop(env);

        let projected = record.as_map("test").unwrap().get("f").unwrap().clone();
        drop(record);

        assert!(
            weak.upgrade().is_none(),
            "dropping the record must drop its sibling field immediately"
        );
        let env = captured(Some(&projected));
        assert_eq!(env.get("tiny"), Some(&Value::int(1)));
        assert!(env.binding("huge").is_none());
    }
}
