//! Numeric rounding builtins.
//!
//! All four take a Float only, since an integer is already rounded.  `round`
//! stays in Float even at zero places: `round 3.7 0` is `4.0`.

use crate::data::Finite;
use crate::error::Error;
use crate::fact::{
    DecodeCause, Expected, InvalidCause, InvalidFailure, Number, Reason, ValueShape,
};
use crate::shell::runtime::{Settled, Value, View};

/// The largest `places` for which `10^places` is still finite in `f64`.
const MAX_PLACES: i64 = 308;

const TWO_POW_53: f64 = 9_007_199_254_740_992.0;

fn float(name: &str, val: &Value) -> Settled<Finite> {
    match val.view() {
        View::Float(f) => Ok(f),
        _ => Err(val
            .expected(name, Expected::Shape(ValueShape::Float))
            .into()),
    }
}

fn to_int(name: &str, args: &[Value], op: fn(f64) -> f64) -> Settled<Value> {
    let x = float(name, &args[0])?;
    Finite::new(op(x.get()))
        .and_then(Finite::to_i64)
        .map(Value::int)
        .ok_or_else(|| Error::invalid(name, InvalidCause::IntegerRange(x)).into())
}

pub(super) fn builtin_round(args: &[Value]) -> Settled<Value> {
    let x = float("round", &args[0])?;
    let invalid_places = |cause| {
        Error::new(Reason::Invalid(Box::new(
            InvalidFailure::new("round".into(), cause).index(1usize.into()),
        )))
    };
    let View::Int(places) = args[1].view() else {
        return Err(invalid_places(InvalidCause::Decode(DecodeCause::Shape {
            expected: Expected::Shape(ValueShape::Int),
            found: args[1].found(),
        }))
        .into());
    };
    if !(0..=MAX_PLACES).contains(&places) {
        return Err(invalid_places(InvalidCause::Range {
            value: Number::Int(places),
            minimum: Number::Int(0),
            maximum: Number::Int(MAX_PLACES),
        })
        .into());
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "places is range-checked to 0..=MAX_PLACES just above"
    )]
    let factor = 10f64.powi(places as i32);
    let scaled = x.get() * factor;
    // From 2^53 on, 10^-places is at most the spacing of Floats at `x`, so `x` is its own rounding.
    let rounded = if scaled.abs() >= TWO_POW_53 {
        x
    } else {
        Finite::new(scaled.round() / factor).expect("|scaled| < 2^53 and factor >= 1")
    };
    Ok(Value::float(rounded))
}

pub(super) fn builtin_floor(args: &[Value]) -> Settled<Value> {
    to_int("floor", args, f64::floor)
}

pub(super) fn builtin_ceil(args: &[Value]) -> Settled<Value> {
    to_int("ceil", args, f64::ceil)
}

pub(super) fn builtin_trunc(args: &[Value]) -> Settled<Value> {
    to_int("trunc", args, f64::trunc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(x: f64, places: i64) -> Settled<Value> {
        let x = Value::float(Finite::new(x).expect("finite input"));
        builtin_round(&[x, Value::int(places)])
    }

    #[test]
    fn round_answers_every_finite_float() {
        let cases = [
            (308, &[f64::MAX, -f64::MAX, 1e300, 2.5, 0.1, -0.0][..]),
            (0, &[3.0, -0.0, f64::MAX]),
        ];
        for (places, xs) in cases {
            for &x in xs {
                let Ok(value) = round(x, places) else {
                    panic!("round {x} {places} failed");
                };
                let View::Float(y) = value.view() else {
                    panic!("round {x} {places} is not a Float");
                };
                assert_eq!(y.get().to_bits(), x.to_bits(), "round {x} {places}");
            }
        }
        for places in [-1, MAX_PLACES + 1] {
            assert!(round(3.0, places).is_err(), "places {places}");
        }
    }
}
