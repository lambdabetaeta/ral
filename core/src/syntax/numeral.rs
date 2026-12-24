//! Numeral grammar for lexing, signed operands, and
//! [`WordLiteral::classify`](super::ast::WordLiteral::classify).

use crate::data::Finite;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Int,
    Float,
}

impl Shape {
    /// What is wrong with `numeral`, of this shape, when its kind cannot hold it.
    pub(crate) fn too_large(self, numeral: &str) -> String {
        let (kind, low, high) = match self {
            Self::Int => ("an `Int`", i64::MIN.to_string(), i64::MAX.to_string()),
            Self::Float => {
                let end = |x| Finite::new(x).expect("finite").to_string();
                ("a `Float`", end(f64::MIN), end(f64::MAX))
            }
        };
        format!("`{numeral}` is too large for {kind}, which runs from {low} to {high}")
    }
}

/// The cure for [`Shape::too_large`].
pub(crate) fn quote_hint(numeral: &str) -> String {
    format!("quote it if you mean the text: `'{numeral}'`")
}

fn digits(b: &[u8]) -> usize {
    b.iter().take_while(|c| c.is_ascii_digit()).count()
}

/// Longest numeral prefix of `s`: its byte length and shape.
///   Int   = sign? digits
///   Float = sign? (digits . digits? | . digits) (e sign? digits)?
/// A float wants a point: `1e6` has prefix `1`, an Int.
pub(crate) fn prefix(s: &str) -> Option<(usize, Shape)> {
    let b = s.as_bytes();
    let sign = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let int = digits(&b[sign..]);
    let at = sign + int;
    if b.get(at) != Some(&b'.') {
        return (int > 0).then_some((at, Shape::Int));
    }
    let frac = digits(&b[at + 1..]);
    if int + frac == 0 {
        return None;
    }
    let mut end = at + 1 + frac;
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let exp = digits(&b[end + 1 + sign..]);
        if exp > 0 {
            end += 1 + sign + exp;
        }
    }
    Some((end, Shape::Float))
}

/// The shape of `s` when the whole of it is a numeral, whatever its range.
pub(crate) fn shape(s: &str) -> Option<Shape> {
    prefix(s).and_then(|(n, shape)| (n == s.len()).then_some(shape))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::ast::WordLiteral;

    #[test]
    fn prefix_reads_the_longest_numeral() {
        use Shape::{Float, Int};
        for (s, want) in [
            ("5", Some((1, Int))),
            ("007", Some((3, Int))),
            ("-0", Some((2, Int))),
            ("1abc", Some((1, Int))),
            ("1e6", Some((1, Int))),
            ("2.", Some((2, Float))),
            (".5", Some((2, Float))),
            ("+.5", Some((3, Float))),
            ("1.50", Some((4, Float))),
            ("1.5e+3-.5", Some((6, Float))),
            ("1.5e", Some((3, Float))),
            ("1.5e+", Some((3, Float))),
            ("1.0e300", Some((7, Float))),
            ("3.10.1", Some((4, Float))),
            (".", None),
            ("-", None),
            (".e5", None),
            ("v1", None),
            ("", None),
        ] {
            assert_eq!(prefix(s), want, "{s:?}");
        }
    }

    #[test]
    fn a_word_is_a_numeral_when_the_whole_of_it_is_one() {
        for (s, numeral) in [
            ("007", true),
            ("+5", true),
            ("2.", true),
            ("1.0e300", true),
            ("1e6", false),
            ("1_000", false),
            ("0x10", false),
            ("3.10.1", false),
            ("007a", false),
        ] {
            assert_eq!(WordLiteral::classify(s).is_some(), numeral, "{s:?}");
        }
        for (s, shape) in [
            ("9223372036854775808", Shape::Int),
            ("-9223372036854775809", Shape::Int),
            ("1.0e999", Shape::Float),
        ] {
            assert_eq!(
                WordLiteral::classify(s),
                Some(WordLiteral::TooLarge(shape)),
                "{s:?}"
            );
        }
    }

    /// Bits and sign included, at every magnitude a float prints at.
    #[test]
    fn a_printed_float_reads_back_as_itself() {
        for f in [
            -0.0,
            3.0,
            0.1,
            1e-7,
            1e16,
            -1e300,
            f64::MIN_POSITIVE,
            f64::MAX,
            1.0 / 3.0,
        ] {
            let spelling = Finite::new(f).expect("finite").to_string();
            let Some(WordLiteral::Float(back)) = WordLiteral::classify(&spelling) else {
                panic!("{spelling:?} must read back as a float");
            };
            assert_eq!(back.get().to_bits(), f.to_bits(), "{spelling:?}");
        }
    }
}
