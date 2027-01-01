//! Map predicates: `keys`, `has`.  Comparison is [`Value::equals`] and
//! [`Value::compare`]; `lt`, `gt` and `is-empty` are the prelude's.
//! The filesystem probes (`exists`, `is-file`, …) live in [`super::fs`].

use crate::shell::runtime::{Settled, Value};

pub(super) fn builtin_keys(args: &[Value]) -> Settled<Value> {
    let m = args[0].as_map("keys")?;
    Ok(Value::list(m.keys().cloned().map(Value::string).collect()))
}

pub(super) fn builtin_has(args: &[Value]) -> Settled<Value> {
    let m = args[0].as_map("has")?;
    let found = m.contains_key(args[1].as_str("has")?);
    Ok(Value::bool(found))
}
