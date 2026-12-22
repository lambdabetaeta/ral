//! Fixed operations on values, and the three reads.

use super::assemble;
use crate::data::Finite;
use crate::fact::{
    Access, ArithmeticFailure, DivOrMod, EvalFailure, Expected, IntegerOverflow, InvariantFailure,
    KeyOrField, Reason, Utf8Subject, ValueShape,
};
use crate::io;
use crate::ir::{Key, Prim, Val};
use crate::shell::runtime::{Break, Env, Error, MapRef, Settled, Signature, Value, View};
use crate::syntax::{ArithOp, BinaryOp, CompareOp, EqOp};

// ── Reads ────────────────────────────────────────────────────────────────

/// `$r[ℓ]`: a record's field.
pub(crate) fn field(val: &Value, label: &str) -> Result<Value, Error> {
    match val.view() {
        View::Map(fields) => entry(fields, label, KeyOrField::Field),
        _ => Err(unreadable(val, Access::Field(label.into()))),
    }
}

/// `$xs[n]`: a list's element, counting from 0.
pub(crate) fn position(val: &Value, n: usize) -> Result<Value, Error> {
    let View::List(items) = val.view() else {
        return Err(unreadable(val, Access::Position(n.into())));
    };
    items.get(n).cloned().ok_or_else(|| {
        evaluation(EvalFailure::IndexBounds {
            index: n.into(),
            length: items.len().into(),
        })
    })
}

/// `$m[k]`: a map's value at a computed key.
pub(crate) fn lookup(val: &Value, key: &Value) -> Result<Value, Error> {
    let View::String(key) = key.view() else {
        return Err(key.expected("lookup", Expected::Shape(ValueShape::String)));
    };
    match val.view() {
        View::Map(m) => entry(m, key, KeyOrField::Key),
        _ => Err(unreadable(val, Access::Key(key.to_string()))),
    }
}

fn entry(map: MapRef<'_>, key: &str, kind: KeyOrField) -> Result<Value, Error> {
    map.get(key).cloned().ok_or_else(|| {
        evaluation(EvalFailure::MissingEntry {
            kind,
            key: key.into(),
            available: map.keys().map(str::to_owned).collect(),
        })
    })
}

fn unreadable(val: &Value, access: Access) -> Error {
    evaluation(EvalFailure::Unreadable {
        access,
        found: val.found(),
    })
}

fn evaluation(cause: EvalFailure) -> Error {
    Error::new(Reason::Evaluation(Box::new(cause)))
}

fn arithmetic_error(cause: ArithmeticFailure) -> Error {
    evaluation(EvalFailure::Arithmetic(cause))
}

// ── Primitive ops ────────────────────────────────────────────────────────

pub(crate) fn eval_prim(
    prim: &Prim,
    env: Env,
    shell: &crate::shell::runtime::Shell,
) -> Settled<Value> {
    let sig = shell.sig();
    Ok(match prim {
        Prim::Binary(op, lhs, rhs) => eval_binary(*op, lhs, rhs, &env, sig)?,
        Prim::Negate(value) => eval_negate(value, &env, sig)?,
        Prim::Not(value) => eval_not(value, &env, sig)?,
        Prim::Index { target, key } => {
            let value = Value::close(target, &env, sig)?;
            match &key.item {
                Key::Label(label) => field(&value, label),
                Key::Position(n) => position(&value, *n),
                Key::Data(key) => lookup(&value, &Value::close(key, &env, sig)?),
            }?
        }
        Prim::Update { base, fields } => assemble::eval_update(base, fields, &env, sig)?,
        Prim::List(elems) => assemble::eval_list(elems, &env, sig)?,
        Prim::Map(entries) => assemble::eval_map(entries, &env, shell)?,
        Prim::Render(value) => Value::string(render(&Value::close(value, &env, sig)?)?),
        Prim::Concat(parts) => {
            let mut text = String::new();
            for value in parts {
                text.push_str(Value::close(value, &env, sig)?.as_str("concat")?);
            }
            Value::string(text)
        }
        Prim::Decode(value) => {
            let value = Value::close(value, &env, sig)?;
            // Release the capture's scope before taking over its buffer.
            drop(env);
            let View::Bytes(bytes) = value.view() else {
                return Err(Error::new(Reason::Invariant(Box::new(
                    InvariantFailure::CaptureNotBytes(value.shape()),
                )))
                .into());
            };
            let bytes = bytes.clone();
            drop(value);
            let mut bytes = bytes.into_vec();
            bytes.truncate(io::without_terminator(&bytes).len());
            Value::string(crate::shell::runtime::decode_utf8_strict(
                bytes,
                "capture",
                Utf8Subject::CapturedOutput,
            )?)
        }
    })
}

fn render(value: &Value) -> Result<String, Error> {
    if let Some(text) = value.scalar_text() {
        return Ok(text);
    }
    Err(evaluation(EvalFailure::Interpolate(value.shape())))
}

/// Boolean negation; rejects any other operand type.
fn eval_not(val: &Val, env: &Env, sig: &Signature) -> Result<Value, Error> {
    let value = Value::close(val, env, sig)?;
    match value.view() {
        View::Bool(b) => Ok(Value::bool(!b)),
        _ => Err(value.expected("not", Expected::Shape(ValueShape::Bool))),
    }
}

/// `-v` on a number, `Int` overflow-checked as [`arithmetic`] is.
fn eval_negate(val: &Val, env: &Env, sig: &Signature) -> Result<Value, Error> {
    let value = Value::close(val, env, sig)?;
    match value.view() {
        View::Int(n) => n.checked_neg().map(Value::int).ok_or_else(|| {
            arithmetic_error(ArithmeticFailure::IntegerOverflow(IntegerOverflow::Negate(
                n,
            )))
        }),
        View::Float(f) => Ok(Value::float(-f)),
        _ => Err(not_numeric(&value)),
    }
}

/// Arithmetic, comparison, or equality; both operands evaluate, left first.
fn eval_binary(op: BinaryOp, lhs: &Val, rhs: &Val, env: &Env, sig: &Signature) -> Settled<Value> {
    let l = Value::close(lhs, env, sig).map_err(Break::from)?;
    let r = Value::close(rhs, env, sig).map_err(Break::from)?;
    binop(&l, op, &r)
}

fn not_numeric(val: &Value) -> Error {
    val.expected(
        "arithmetic",
        Expected::AnyOf(vec![ValueShape::Int, ValueShape::Float]),
    )
}

/// `==`/`!=` use [`Value::equals`]; closures refuse comparison.
fn binop(l: &Value, op: BinaryOp, r: &Value) -> Settled<Value> {
    match op {
        BinaryOp::Eq(EqOp::Eq) => Ok(Value::bool(l.equals(r)?)),
        BinaryOp::Eq(EqOp::Ne) => Ok(Value::bool(!l.equals(r)?)),
        BinaryOp::Compare(c) => compare(l, c, r),
        BinaryOp::Arith(a) => Ok(arithmetic(l, a, r)?),
    }
}

/// Ordering is [`Value::compare`], shared with `sort-list`.
fn compare(l: &Value, op: CompareOp, r: &Value) -> Settled<Value> {
    Ok(Value::bool(op.holds(l.compare(r, "comparison")?)))
}

/// `Int` operands use checked `i64` arithmetic. A `Float` operand promotes
/// both operands; `%` accepts only `Int` operands.
fn arithmetic(l: &Value, op: ArithOp, r: &Value) -> Result<Value, Error> {
    let div_zero = || arithmetic_error(ArithmeticFailure::ZeroDivisor(DivOrMod::Div));
    match (l.view(), r.view()) {
        (View::Int(a), View::Int(b)) => match (op, b) {
            (ArithOp::Div, 0) => Err(div_zero()),
            (ArithOp::Mod, 0) => Err(arithmetic_error(ArithmeticFailure::ZeroDivisor(
                DivOrMod::Mod,
            ))),
            _ => op.int(a, b).map(Value::int).ok_or_else(|| {
                arithmetic_error(ArithmeticFailure::IntegerOverflow(
                    IntegerOverflow::Binary {
                        operator: op,
                        left: a,
                        right: b,
                    },
                ))
            }),
        },
        _ => match (l.as_float(), r.as_float()) {
            (Some(a), Some(b)) => {
                if op == ArithOp::Div && b == 0.0 {
                    return Err(div_zero());
                }
                let v = op
                    .float(a, b)
                    .ok_or_else(|| arithmetic_error(ArithmeticFailure::ModuloNeedsIntegers))?;
                // Finite operands with a nonzero divisor can still overflow to ±∞.
                Finite::new(v).map(Value::float).ok_or_else(|| {
                    arithmetic_error(ArithmeticFailure::FloatOverflow {
                        operator: op,
                        left: Finite::new(a).expect("finite numeric operand"),
                        right: Finite::new(b).expect("finite numeric operand"),
                    })
                })
            }
            (None, _) => Err(not_numeric(l)),
            (_, None) => Err(not_numeric(r)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(result: Result<Value, Error>) -> String {
        result.expect_err("a refusal").describe().into_owned()
    }

    #[test]
    fn a_failed_read_names_its_access_and_what_there_was() {
        let map = Value::map([("a".into(), Value::int(1))]);
        let b = Value::string("b");
        for (read, why) in [
            (field(&map, "b"), "field \"b\" not found"),
            (lookup(&map, &b), "key \"b\" not found"),
            (
                position(&Value::EMPTY_LIST, 3),
                "index 3 out of bounds for list of length 0",
            ),
            (
                field(&b, "a"),
                "cannot read the field \"a\" from the string \"b\"",
            ),
            (
                lookup(&Value::int(1), &b),
                "cannot read the key \"b\" from the integer 1",
            ),
            (
                position(&map, 0),
                "cannot read the position 0 from a record",
            ),
        ] {
            assert_eq!(describe(read), why);
        }
    }

    #[test]
    fn arithmetic_refuses_what_has_no_number() {
        let float = |f| Value::float(Finite::new(f).unwrap());
        let int = Value::int;
        for (left, op, right, why) in [
            (
                int(i64::MAX),
                ArithOp::Add,
                int(1),
                "integer add overflow for 9223372036854775807 and 1",
            ),
            (
                int(i64::MIN),
                ArithOp::Sub,
                int(1),
                "integer subtract overflow for -9223372036854775808 and 1",
            ),
            (
                int(i64::MAX),
                ArithOp::Mul,
                int(2),
                "integer multiply overflow for 9223372036854775807 and 2",
            ),
            (
                int(i64::MIN),
                ArithOp::Div,
                int(-1),
                "integer divide overflow for -9223372036854775808 and -1",
            ),
            (
                int(i64::MIN),
                ArithOp::Mod,
                int(-1),
                "integer modulo overflow for -9223372036854775808 and -1",
            ),
            (int(1), ArithOp::Div, int(0), "division by zero"),
            (int(1), ArithOp::Mod, int(0), "modulo by zero"),
            (float(1.0), ArithOp::Div, float(0.0), "division by zero"),
            (
                float(f64::MAX),
                ArithOp::Mul,
                int(2),
                "floating-point multiply overflow for 1.7976931348623157e308 and 2.0",
            ),
            (float(1.5), ArithOp::Mod, int(2), "% requires Int operands"),
        ] {
            assert_eq!(describe(arithmetic(&left, op, &right)), why);
        }
    }

    /// Text, a number or a Bool alone is interpolated.
    #[test]
    fn interpolation_refuses_what_is_no_scalar() {
        for value in [
            Value::UNIT,
            Value::bytes(vec![]),
            Value::EMPTY_LIST,
            Value::EMPTY_MAP,
            Value::variant("t", None),
            crate::shell::runtime::block_over(&Env::new()),
        ] {
            let refusal = evaluation(EvalFailure::Interpolate(value.shape()));
            assert_eq!(render(&value).unwrap_err().reason, refusal.reason);
        }
    }
}
