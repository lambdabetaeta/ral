//! ral's structural equality and exact numeric order.

use super::{Error, Settled, Value, View};
use crate::data::Finite;
use crate::fact::{EqualityOrOrder, EvalFailure, Reason, ValueShape};
use std::cmp::Ordering;

fn cmp_int_float(i: i64, f: Finite) -> Ordering {
    let Some(whole) = f.to_i64() else {
        return if f.get() > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    };
    // `f - trunc(f)` is never `-0.0`.
    i.cmp(&whole)
        .then_with(|| 0.0_f64.total_cmp(&(f.get() - f.get().trunc())))
}
fn comparison_error(
    left: ValueShape,
    right: ValueShape,
    operation: &str,
    relation: EqualityOrOrder,
) -> Error {
    Error::new(Reason::Evaluation(Box::new(EvalFailure::Compare {
        operation: operation.into(),
        relation,
        left,
        right,
    })))
}
impl Value {
    fn number_order(&self, other: &Self) -> Option<Ordering> {
        match (self.view(), other.view()) {
            (View::Int(a), View::Int(b)) => Some(a.cmp(&b)),
            (View::Int(a), View::Float(b)) => Some(cmp_int_float(a, b)),
            (View::Float(a), View::Int(b)) => Some(cmp_int_float(b, a).reverse()),
            (View::Float(a), View::Float(b)) => Some(a.cmp(&b)),
            _ => None,
        }
    }
    /// # Errors
    /// Either side is a block or handle.
    pub(crate) fn equals(&self, other: &Self) -> Settled<bool> {
        // A pair carries whether its map entry's keys agree, a disagreement
        // reported as the pair is reached: after the earlier entries, before
        // this entry's values.
        let mut work = vec![(true, self, other)];
        while let Some((keys_agree, left, right)) = work.pop() {
            if !keys_agree {
                return Ok(false);
            }
            let (left_labels, left) = left.peel_variants();
            let (right_labels, right) = right.peel_variants();
            if left_labels.iter().zip(&right_labels).any(|(a, b)| a != b) {
                return Ok(false);
            }
            let shapes = match left_labels.len().cmp(&right_labels.len()) {
                Ordering::Less if left.opacity().is_some() => {
                    Some((left.shape(), ValueShape::Variant))
                }
                Ordering::Greater if right.opacity().is_some() => {
                    Some((ValueShape::Variant, right.shape()))
                }
                Ordering::Less | Ordering::Greater => return Ok(false),
                Ordering::Equal => None,
            };
            if let Some((left, right)) = shapes {
                return Err(
                    comparison_error(left, right, "equality", EqualityOrOrder::Equality).into(),
                );
            }
            // An absent tag payload short-circuits before inspecting the other payload.
            if !left_labels.is_empty() && left.is_unit() != right.is_unit() {
                return Ok(false);
            }
            let equal = match (left.view(), right.view()) {
                (View::Unit, View::Unit) => true,
                (View::Bool(a), View::Bool(b)) => a == b,
                (View::Int(_) | View::Float(_), View::Int(_) | View::Float(_)) => {
                    left.number_order(right) == Some(Ordering::Equal)
                }
                (View::String(a), View::String(b)) => a == b,
                (View::Bytes(a), View::Bytes(b)) => a == b,
                (View::List(a), View::List(b)) => {
                    let same_len = a.len() == b.len();
                    if same_len {
                        let pairs = a.iter().zip(b.iter()).rev();
                        work.extend(pairs.map(|(x, y)| (true, x, y)));
                    }
                    same_len
                }
                (View::Map(a), View::Map(b)) => {
                    let same_len = a.len() == b.len();
                    if same_len {
                        let entries = a.iter().zip(b.iter()).rev();
                        work.extend(entries.map(|((ka, x), (kb, y))| (ka == kb, x, y)));
                    }
                    same_len
                }
                _ if left.opacity().is_some() || right.opacity().is_some() => {
                    return Err(comparison_error(
                        left.shape(),
                        right.shape(),
                        "equality",
                        EqualityOrOrder::Equality,
                    )
                    .into());
                }
                _ => false,
            };
            if !equal {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// # Errors
    /// Anything but numbers or two strings.
    pub(crate) fn compare(&self, other: &Self, op: &str) -> Settled<Ordering> {
        if let Some(order) = self.number_order(other) {
            return Ok(order);
        }
        match (self.view(), other.view()) {
            (View::String(a), View::String(b)) => Ok(a.cmp(b)),
            _ => Err(
                comparison_error(self.shape(), other.shape(), op, EqualityOrOrder::Order).into(),
            ),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::{Env, block_over};
    use Ordering::{Equal, Less};

    /// Past 2^53 a float holds no odd integer, yet the order is exact.
    #[test]
    fn mixed_int_float_order_is_exact() {
        const TWO_53: i64 = 1 << 53;
        let float = |f| Value::float(Finite::new(f).unwrap());
        for (left, right, order) in [
            (Value::int(TWO_53), float(9_007_199_254_740_992.0), Equal),
            (float(9_007_199_254_740_992.0), Value::int(TWO_53 + 1), Less),
            (
                Value::int(i64::MAX),
                float(9_223_372_036_854_775_808.0),
                Less,
            ),
            (
                Value::int(i64::MIN),
                float(-9_223_372_036_854_775_808.0),
                Equal,
            ),
            (Value::int(0), float(0.5), Less),
            (Value::int(-1), float(-0.5), Less),
        ] {
            assert_eq!(
                left.compare(&right, "test").unwrap(),
                order,
                "{left} {right}"
            );
            assert_eq!(
                right.compare(&left, "test").unwrap(),
                order.reverse(),
                "{right} {left}"
            );
            assert_eq!(
                left.equals(&right).unwrap(),
                order == Equal,
                "{left} {right}"
            );
        }
    }

    #[test]
    fn a_suspension_refuses_even_nested_but_a_first_false_stops_the_walk() {
        let block = block_over(&Env::EMPTY);
        let item = |n| Value::list(vec![Value::int(n), block.clone()]);
        assert!(item(1).equals(&item(1)).is_err());
        assert!(!item(1).equals(&item(2)).unwrap());
        assert!(block.equals(&Value::int(1)).is_err());
    }
}
