//! Any JSON document as first-order data, read in one loop.

use super::JsonRef;
use super::syntax::JsonKind;
use crate::data::token::assemble;
use crate::data::{FOValue, Finite, Token};
use crate::fact::{CodecJsonNumberFailure, JsonValueNumberCause};

/// `root` as data: `null` is `()`, an array a list, and an object a map of its
/// members in document order, a repeated key kept.
///
/// # Errors
/// A number that is neither an `Int` nor a finite `Float`.
///
/// # Panics
/// Never: a parsed number node keeps its text.
pub fn read(root: JsonRef<'_, '_>) -> Result<FOValue, CodecJsonNumberFailure> {
    enum Pending<'d, 'a> {
        Node(JsonRef<'d, 'a>),
        Key(&'d str),
    }
    let mut pending = vec![Pending::Node(root)];
    let tokens = std::iter::from_fn(move || {
        let node = match pending.pop()? {
            Pending::Key(key) => return Some(Ok(Token::Key(key.to_owned()))),
            Pending::Node(node) => node,
        };
        Some(match &node.node().kind {
            JsonKind::Null => Ok(Token::Unit),
            JsonKind::Bool(value) => Ok(Token::Bool(*value)),
            JsonKind::Number => number(node.number().expect("a number node has its text")),
            JsonKind::String(value) => Ok(Token::String(value.to_string())),
            JsonKind::Array(items) => {
                pending.extend(items.iter().rev().map(|id| Pending::Node(node.child(*id))));
                Ok(Token::List(items.len()))
            }
            JsonKind::Object(members) => {
                for member in members.iter().rev() {
                    pending.push(Pending::Node(node.child(member.value)));
                    pending.push(Pending::Key(&member.name));
                }
                Ok(Token::Map(members.len()))
            }
        })
    });
    assemble(tokens).map_err(|(_, failure)| failure)
}

/// An `Int` if `text` is one, else a finite `Float`. `serde_json` refuses only
/// a magnitude beyond `f64`'s, which is not finite.
fn number(text: &str) -> Result<Token, CodecJsonNumberFailure> {
    let refuse = |cause| CodecJsonNumberFailure {
        text: text.into(),
        cause,
    };
    let Ok(number) = serde_json::from_str::<serde_json::Number>(text) else {
        return Err(refuse(JsonValueNumberCause::NonFinite));
    };
    if let Some(value) = number.as_i64() {
        return Ok(Token::Int(value));
    }
    if !number.is_f64() {
        return Err(refuse(JsonValueNumberCause::OutOfI64));
    }
    number
        .as_f64()
        .and_then(Finite::new)
        .map(Token::Float)
        .ok_or_else(|| refuse(JsonValueNumberCause::NonFinite))
}

#[cfg(test)]
mod tests;
