//! Pure collection assembly.

use crate::fact::{EvalFailure, Expected, Reason, ValueShape};
use crate::ir::{MapEntryV, Val, ValListElem};
use crate::shell::runtime::{Break, Env, Error, Settled, Shell, Signature, Value, View};
use crate::source::Spanned;
use crate::syntax::Name;
use std::collections::HashSet;

/// Evaluated left to right; `[head, ...$tail]` conses directly and spreads share persistent nodes.
pub(super) fn eval_list(elems: &[ValListElem], env: &Env, sig: &Signature) -> Result<Value, Error> {
    use ValListElem::{Single, Spread};

    let close = |elem: &Spanned<Val>| Value::close(&elem.item, env, sig);
    if let [Single(head), Spread(tail)] = elems {
        let head = close(head)?;
        let tail = close(tail)?;
        return Ok(tail.as_list("spread")?.cons(head));
    }
    elems.iter().try_fold(Value::EMPTY_LIST, |acc, elem| {
        let View::List(items) = acc.view() else {
            unreachable!("the accumulator is a list")
        };
        Ok(match elem {
            Single(x) => items.snoc(close(x)?),
            Spread(xs) => items.concat(close(xs)?.as_list("spread")?),
        })
    })
}

pub(super) fn eval_update(
    base: &Spanned<Val>,
    fields: &[(Name, Spanned<Val>)],
    env: &Env,
    sig: &Signature,
) -> Result<Value, Error> {
    let mut seen = HashSet::with_capacity(fields.len());
    let mut updates = Vec::with_capacity(fields.len());
    for (key, value) in fields {
        if !seen.insert(key.as_ref()) {
            return Err(duplicate_key(key));
        }
        updates.push((key.clone(), Value::close(&value.item, env, sig)?));
    }
    let base = Value::close(&base.item, env, sig)?;
    Ok(base.as_map("spread")?.insert_many(updates))
}

pub(super) fn eval_map(entries: &[MapEntryV], env: &Env, shell: &Shell) -> Settled<Value> {
    let sig = shell.sig();
    let mut seen = HashSet::new();
    let mut duplicate = None;
    let mut explicit = Vec::new();
    let mut spreads = Vec::new();
    for entry in entries {
        match entry {
            MapEntryV::Entry(key, value) => {
                let formed = Value::close(&key.item, env, sig)
                    .map_err(|error| Break::from(error).locate("map", key.span, shell))?;
                let View::String(label) = formed.view() else {
                    return Err(Break::from(
                        formed.expected("map", Expected::Shape(ValueShape::String)),
                    )
                    .locate("map", key.span, shell));
                };
                let label: Name = label.as_str().into();
                if !seen.insert(label.clone()) && duplicate.is_none() {
                    duplicate = Some((label.clone(), key.span));
                }
                let value = Value::close(&value.item, env, sig)
                    .map_err(|error| Break::from(error).locate("map", value.span, shell))?;
                explicit.push((label, value));
            }
            MapEntryV::Spread(value) => {
                let formed = Value::close(&value.item, env, sig)
                    .map_err(|error| Break::from(error).locate("map", value.span, shell))?;
                formed
                    .as_map("spread")
                    .map_err(|error| Break::from(error).locate("map", value.span, shell))?;
                spreads.push(formed);
            }
        }
    }
    if let Some((label, span)) = duplicate {
        return Err(Break::from(duplicate_key(&label)).locate("map", span, shell));
    }
    let mut result = spreads
        .into_iter()
        .reduce(|acc, extra| match (acc.view(), extra.view()) {
            (View::Map(left), View::Map(right)) => left.union(right),
            _ => unreachable!("spreads were validated as maps above"),
        })
        .unwrap_or(Value::EMPTY_MAP);
    if !explicit.is_empty() {
        let View::Map(map) = result.view() else {
            unreachable!("the accumulator is a map")
        };
        result = map.insert_many(explicit);
    }
    Ok(result)
}

fn duplicate_key(key: &str) -> Error {
    Error::new(Reason::Evaluation(Box::new(EvalFailure::DuplicateMapKey(
        key.into(),
    ))))
}
