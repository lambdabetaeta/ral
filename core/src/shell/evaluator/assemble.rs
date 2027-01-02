//! Pure collection assembly.

use crate::fact::{EvalFailure, ValueShape};
use crate::ir::Val;
use crate::shell::runtime::{Break, Env, Error, Settled, Shell, Signature, Value, View};
use crate::source::Spanned;
use crate::syntax::{Elem, Keyed, Name};
use std::collections::HashSet;

/// Evaluated left to right, each run of written elements laid down at once;
/// spreads share persistent nodes, so `[head, ...$tail]` is a cons.
pub(super) fn eval_list(
    elems: &[Elem<Spanned<Val>>],
    env: &Env,
    sig: &Signature,
) -> Result<Value, Error> {
    let close = |elem: &Spanned<Val>| Value::close(&elem.item, env, sig);
    elems
        .chunk_by(|a, b| a.single().is_some() && b.single().is_some())
        .try_fold(Value::EMPTY_LIST, |laid, run| {
            let next = if let [Elem::Spread(xs)] = run {
                close(xs)?
            } else {
                let written = run.iter().map(Elem::slot).map(close);
                Value::list(written.collect::<Result<_, _>>()?)
            };
            Ok(laid.as_list("spread")?.concat(next.as_list("spread")?))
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

/// Entries are laid down left to right, each run of written ones at once and a later
/// one replacing an earlier; all operands run before a repeated written key is refused.
pub(super) fn eval_map(
    entries: &[Keyed<Spanned<Val>, Spanned<Val>>],
    env: &Env,
    shell: &Shell,
) -> Settled<Value> {
    let at = |span, error: Error| Break::from(error).locate("map", span, shell);
    let close = |operand: &Spanned<Val>| {
        Value::close(&operand.item, env, shell.sig()).map_err(|error| at(operand.span, error))
    };
    let mut seen = HashSet::new();
    let mut duplicate = None;
    let mut map = Value::EMPTY_MAP;
    let mut written = Vec::new();
    for entry in entries {
        match entry {
            Keyed::Entry(key, value) => {
                let formed = close(key)?;
                let View::String(label) = formed.view() else {
                    return Err(at(key.span, formed.expected("map", ValueShape::String)));
                };
                if !seen.insert(label.clone()) {
                    duplicate.get_or_insert_with(|| (label.to_string(), key.span));
                }
                written.push((label.clone(), close(value)?));
            }
            Keyed::Spread(value) => {
                let spread = close(value)?;
                let spread = (spread.as_map("spread")).map_err(|error| at(value.span, error))?;
                let laid = map.as_map("map")?.insert_many(std::mem::take(&mut written));
                map = spread.laid_over(laid.as_map("map")?);
            }
        }
    }
    if let Some((label, span)) = duplicate {
        return Err(at(span, Error::new(EvalFailure::DuplicateMapKey(label))));
    }
    Ok(map.as_map("map")?.insert_many(written))
}
