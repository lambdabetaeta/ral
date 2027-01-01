//! Pure collection assembly.

use crate::fact::{EvalFailure, ValueShape};
use crate::ir::Val;
use crate::shell::runtime::{Break, Env, Error, Settled, Shell, Signature, Value, View};
use crate::source::Spanned;
use crate::syntax::{Elem, Keyed, Name};
use std::collections::HashSet;

/// Evaluated left to right; `[head, ...$tail]` conses directly and spreads share persistent nodes.
pub(super) fn eval_list(
    elems: &[Elem<Spanned<Val>>],
    env: &Env,
    sig: &Signature,
) -> Result<Value, Error> {
    use Elem::{Single, Spread};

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
    let updates = fields
        .iter()
        .map(|(key, value)| Ok((key.clone(), Value::close(&value.item, env, sig)?)))
        .collect::<Result<Vec<_>, Error>>()?;
    let base = Value::close(&base.item, env, sig)?;
    Ok(base.as_map("spread")?.insert_many(updates))
}

/// Entries are laid down left to right, a later one replacing an earlier; all
/// operands run before a repeated written key is refused.
pub(super) fn eval_map(
    entries: &[Keyed<Spanned<Val>, Spanned<Val>>],
    env: &Env,
    shell: &Shell,
) -> Settled<Value> {
    let close = |operand: &Spanned<Val>| {
        Value::close(&operand.item, env, shell.sig())
            .map_err(|error| Break::from(error).locate("map", operand.span, shell))
    };
    let mut seen = HashSet::new();
    let mut duplicate = None;
    let mut map = Value::EMPTY_MAP;
    for entry in entries {
        let View::Map(laid) = map.view() else {
            unreachable!("the accumulator is a map")
        };
        map = match entry {
            Keyed::Entry(key, value) => {
                let formed = close(key)?;
                let View::String(label) = formed.view() else {
                    return Err(Break::from(formed.expected("map", ValueShape::String))
                        .locate("map", key.span, shell));
                };
                let label = label.clone();
                if !seen.insert(label.clone()) && duplicate.is_none() {
                    duplicate = Some((label.clone(), key.span));
                }
                laid.insert_many([(label, close(value)?)])
            }
            Keyed::Spread(value) => close(value)?
                .as_map("spread")
                .map_err(|error| Break::from(error).locate("map", value.span, shell))?
                .laid_over(laid),
        };
    }
    if let Some((label, span)) = duplicate {
        let failure = EvalFailure::DuplicateMapKey(label.to_string());
        let error = Error::new(failure);
        return Err(Break::from(error).locate("map", span, shell));
    }
    Ok(map)
}
