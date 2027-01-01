//! Any JSON document as first-order data, read in one loop.

use super::JsonRef;
use super::syntax::JsonKind;
use crate::data::token::{Assemble, assemble};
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
    read_as(root)
}

/// [`read`], building a `T` directly; a repeated key is as `T::map` takes it.
pub(crate) fn read_as<T: Assemble>(root: JsonRef<'_, '_>) -> Result<T, CodecJsonNumberFailure> {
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

/// The spelling of a grammatical JSON number decides its kind: without `.`, `e`
/// or `E` it is an `Int`, otherwise a finite `Float`.
fn number(text: &str) -> Result<Token, CodecJsonNumberFailure> {
    let refuse = |cause| CodecJsonNumberFailure {
        text: text.into(),
        cause,
    };
    if text.contains(['.', 'e', 'E']) {
        text.parse()
            .ok()
            .and_then(Finite::new)
            .map(Token::Float)
            .ok_or_else(|| refuse(JsonValueNumberCause::NonFinite))
    } else {
        text.parse()
            .map(Token::Int)
            .map_err(|_| refuse(JsonValueNumberCause::OutOfI64))
    }
}

#[cfg(test)]
mod tests;
