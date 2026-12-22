//! Denotation of value syntax `⟦V⟧_{ρ,Σ}` into evaluated [`Value`]s.

use super::signature::{Signature, lookup};
use super::{Env, Error, Value};
use crate::fact::{EvalFailure, Reason};
use crate::ir::{FieldMap, Val, ValListElem};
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
    pub(crate) fn close_argv(
        argv: &[ValListElem],
        env: &Env,
        sig: &Signature,
    ) -> Result<Vec<Self>, Error> {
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
    use crate::io::terminal::{InteractiveMode, TerminalState};
    use crate::ir::{CompKind, Node};
    use crate::shell::runtime::{Binding, View, captured};
    use crate::source::Spanned;
    use std::collections::BTreeMap;

    fn variable(name: &str) -> Spanned<Val> {
        Spanned::synthetic(Val::Variable(name.into()))
    }

    #[test]
    fn terminal_records_match_their_closed_scheme_in_every_mode() {
        let mut u = crate::typecheck::Unifier::new();
        let scheme = u.import_scheme(&TerminalState::scheme());
        let id = u.instantiate(scheme);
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
                .expect(text);
            assert_eq!(
                value.as_map("test").unwrap().get("mode"),
                Some(&Value::string(text))
            );
        }
    }

    /// A name the environment lacks is the prelude's, a native or a constant.
    #[test]
    fn a_name_reads_through_the_signature() {
        let shell = crate::test_helper::core_shell();
        let mut sig = shell.sig().clone();
        let binding = |n| Binding {
            value: Value::int(n),
            scheme: None,
        };
        sig.install_prelude(Arc::new(
            std::iter::once(("k".into(), binding(7))).collect(),
        ));
        let mut env = Env::EMPTY;
        let read = |name, env: &Env| Value::close(&variable(name).item, env, &sig).unwrap();
        assert_eq!(read("k", &env), Value::int(7));
        env.bind("k".into(), binding(3));
        assert_eq!(read("k", &env), Value::int(3));
        env.unset("k");
        assert_eq!(read("k", &env), Value::int(7));
        assert_eq!(read("true", &env), Value::bool(true));
        assert!(
            matches!(read("has", &env).view(), View::Builtin(entry) if entry.decl.name == "has")
        );
    }

    /// A field taken from a literal record holds nothing of its siblings.
    #[test]
    fn a_projected_closure_retains_only_what_its_own_body_mentions() {
        let mut env = Env::EMPTY;
        for (name, value) in [("tiny", Value::int(1)), ("huge", Value::int(2))] {
            env.bind(
                name.into(),
                Binding {
                    value,
                    scheme: None,
                },
            );
        }
        let body = CompKind::Return(variable("tiny").item);
        let body = Val::Thunk(Node::new(Arc::new(Spanned::synthetic(body))));
        let literal = Val::Record(Node::new(BTreeMap::from([
            ("f".into(), Spanned::synthetic(body)),
            ("blob".into(), variable("huge")),
        ])));
        let record = Value::close(&literal, &env, &Signature::default()).unwrap();
        let env = captured(record.as_map("test").unwrap().get("f"));
        assert_eq!(env.get("tiny"), Some(&Value::int(1)));
        assert!(env.binding("huge").is_none());
    }
}
