//! A first-order value is its pre-order tokens.
//!
//! Head arities make the sequence a prefix code for a single tree.
//! [`FOValue::tokens`] and [`assemble`] keep their stacks on the heap.

use super::{FOValue, Finite, Payload};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::fmt;

/// One step of a first-order value's pre-order walk: a head, then its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Token<S = String, B = Vec<u8>, F = Finite> {
    Unit,
    Bool(bool),
    Int(i64),
    Float(F),
    String(S),
    Bytes(B),
    /// Followed by that many values.
    List(usize),
    /// Followed by that many `Key`, value pairs.
    Map(usize),
    Key(S),
    /// Followed by the payload.
    Tag(S),
    /// A variant with no payload.
    Bare(S),
}

impl<S, B, F> Token<S, B, F> {
    /// # Errors
    /// What `bytes` or `float` refuses.
    pub fn try_map<S2, B2, F2, E>(
        self,
        text: impl FnOnce(S) -> S2,
        bytes: impl FnOnce(B) -> Result<B2, E>,
        float: impl FnOnce(F) -> Result<F2, E>,
    ) -> Result<Token<S2, B2, F2>, E> {
        Ok(match self {
            Self::Unit => Token::Unit,
            Self::Bool(value) => Token::Bool(value),
            Self::Int(value) => Token::Int(value),
            Self::Float(value) => Token::Float(float(value)?),
            Self::String(value) => Token::String(text(value)),
            Self::Bytes(value) => Token::Bytes(bytes(value)?),
            Self::List(len) => Token::List(len),
            Self::Map(len) => Token::Map(len),
            Self::Key(key) => Token::Key(text(key)),
            Self::Tag(label) => Token::Tag(text(label)),
            Self::Bare(label) => Token::Bare(text(label)),
        })
    }
}

impl Token<&str, &[u8]> {
    #[must_use]
    pub fn owned(self) -> Token {
        let bytes = |bytes: &[u8]| Ok::<_, Infallible>(bytes.to_vec());
        let Ok(token) = self.try_map(str::to_owned, bytes, Ok);
        token
    }
}

/// [`FOValue::tokens`]: one cursor per open list or map.
pub struct Tokens<'a> {
    next: Option<&'a FOValue>,
    open: Vec<Cursor<'a>>,
}

enum Cursor<'a> {
    Items(std::slice::Iter<'a, FOValue>),
    Entries(std::slice::Iter<'a, (String, FOValue)>),
}

impl FOValue {
    #[must_use]
    pub fn tokens(&self) -> Tokens<'_> {
        Tokens {
            next: Some(self),
            open: Vec::new(),
        }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<&'a str, &'a [u8]>;

    fn next(&mut self) -> Option<Self::Item> {
        let value = match self.next.take() {
            Some(value) => value,
            None => loop {
                match self.open.last_mut()? {
                    Cursor::Items(items) => {
                        if let Some(item) = items.next() {
                            break item;
                        }
                    }
                    Cursor::Entries(entries) => {
                        if let Some((key, value)) = entries.next() {
                            self.next = Some(value);
                            return Some(Token::Key(key));
                        }
                    }
                }
                self.open.pop();
            },
        };
        Some(match value {
            FOValue::Unit => Token::Unit,
            FOValue::Bool { value } => Token::Bool(*value),
            FOValue::Int { value } => Token::Int(*value),
            FOValue::Float { value } => Token::Float(*value),
            FOValue::String { value } => Token::String(value),
            FOValue::Bytes { value } => Token::Bytes(value),
            FOValue::List { items } => {
                self.open.push(Cursor::Items(items.iter()));
                Token::List(items.len())
            }
            FOValue::Map { entries } => {
                self.open.push(Cursor::Entries(entries.iter()));
                Token::Map(entries.len())
            }
            FOValue::Variant {
                label,
                payload: None,
            } => Token::Bare(label),
            // A payload is the one child `next` holds, so a tag spine opens no cursor.
            FOValue::Variant {
                label,
                payload: Some(payload),
            } => {
                self.next = Some(payload);
                Token::Tag(label)
            }
        })
    }
}

/// A tree [`assemble`] can build.
pub(crate) trait Assemble: Sized {
    /// A scalar: unit, bool, int, float, string or bytes.
    fn leaf(scalar: FOValue) -> Self;
    fn list(items: Vec<Self>) -> Self;
    fn map(entries: Vec<(String, Self)>) -> Self;
    fn variant(label: String, payload: Option<Self>) -> Self;
}

/// Whether `tokens` spell one value, which [`assemble`] trusts.
///
/// # Errors
/// The index of the first token that does not fit, or of the first one missing.
pub(crate) fn one_value<S, B, F>(tokens: &[Token<S, B, F>]) -> Result<(), usize> {
    /// What a head still owes.
    enum Owed {
        Values(usize),
        Entries(usize),
    }
    use Owed::{Entries, Values};
    let mut open = vec![Values(1)];
    for (at, token) in tokens.iter().enumerate() {
        while let Some(Values(0) | Entries(0)) = open.last() {
            open.pop();
        }
        let beneath = match (open.last_mut(), token) {
            (Some(Entries(owed)), Token::Key(_)) => {
                *owed -= 1;
                Values(1)
            }
            (None | Some(Entries(_)), _) | (_, Token::Key(_)) => return Err(at),
            (Some(Values(owed)), token) => {
                *owed -= 1;
                match token {
                    Token::List(len) => Values(*len),
                    Token::Map(len) => Entries(*len),
                    Token::Tag(_) => Values(1),
                    _ => continue,
                }
            }
        };
        open.push(beneath);
    }
    let paid = |owed: &Owed| matches!(owed, Values(0) | Entries(0));
    open.iter().all(paid).then_some(()).ok_or(tokens.len())
}

const SPELLING: &str = "a tree walk's tokens spell one value";

/// The tree `tokens` spell, or the source's first error with its token's index.
///
/// # Panics
/// If the tokens spell no single value: every source is a walk over a tree,
/// or was checked by [`one_value`].
pub(crate) fn assemble<T: Assemble, E>(
    tokens: impl IntoIterator<Item = Result<Token, E>>,
) -> Result<T, (usize, E)> {
    enum Frame<T> {
        List {
            items: Vec<T>,
            owed: usize,
        },
        Map {
            entries: Vec<(String, T)>,
            owed: usize,
            key: Option<String>,
        },
        Tag {
            label: String,
        },
    }
    let mut frames: Vec<Frame<T>> = Vec::new();
    let mut root = None;
    for (index, token) in tokens.into_iter().enumerate() {
        let token = token.map_err(|error| (index, error))?;
        assert!(root.is_none(), "{SPELLING}");
        // A count is what the source claims, so no frame reserves by it.
        let mut value = match token {
            Token::Unit => T::leaf(FOValue::Unit),
            Token::Bool(value) => T::leaf(FOValue::Bool { value }),
            Token::Int(value) => T::leaf(FOValue::Int { value }),
            Token::Float(value) => T::leaf(FOValue::Float { value }),
            Token::String(value) => T::leaf(FOValue::String { value }),
            Token::Bytes(value) => T::leaf(FOValue::Bytes { value }),
            Token::Bare(label) => T::variant(label, None),
            Token::List(0) => T::list(Vec::new()),
            Token::Map(0) => T::map(Vec::new()),
            Token::List(owed) => {
                frames.push(Frame::List {
                    items: Vec::new(),
                    owed,
                });
                continue;
            }
            Token::Map(owed) => {
                frames.push(Frame::Map {
                    entries: Vec::new(),
                    owed,
                    key: None,
                });
                continue;
            }
            Token::Tag(label) => {
                frames.push(Frame::Tag { label });
                continue;
            }
            Token::Key(key) => {
                let Some(Frame::Map {
                    key: slot @ None, ..
                }) = frames.last_mut()
                else {
                    panic!("{SPELLING}");
                };
                *slot = Some(key);
                continue;
            }
        };
        // Attach the finished value to its parent, closing each frame it fills.
        loop {
            match frames.pop() {
                None => {
                    root = Some(value);
                    break;
                }
                Some(Frame::Tag { label }) => value = T::variant(label, Some(value)),
                Some(Frame::List { mut items, owed }) => {
                    items.push(value);
                    if items.len() < owed {
                        frames.push(Frame::List { items, owed });
                        break;
                    }
                    value = T::list(items);
                }
                Some(Frame::Map {
                    mut entries,
                    owed,
                    key,
                }) => {
                    entries.push((key.expect(SPELLING), value));
                    if entries.len() < owed {
                        frames.push(Frame::Map {
                            entries,
                            owed,
                            key: None,
                        });
                        break;
                    }
                    value = T::map(entries);
                }
            }
        }
    }
    Ok(root.expect(SPELLING))
}

impl Assemble for FOValue {
    fn leaf(scalar: FOValue) -> Self {
        scalar
    }
    fn list(items: Vec<Self>) -> Self {
        Self::List {
            items: items.into(),
        }
    }
    fn map(entries: Vec<(String, Self)>) -> Self {
        Self::Map {
            entries: entries.into(),
        }
    }
    fn variant(label: String, payload: Option<Self>) -> Self {
        Self::Variant {
            label,
            payload: payload.map(Payload::from),
        }
    }
}

impl Clone for FOValue {
    fn clone(&self) -> Self {
        let Ok(value) = assemble(
            self.tokens()
                .map(|token| Ok::<_, Infallible>(token.owned())),
        );
        value
    }
}

impl PartialEq for FOValue {
    fn eq(&self, other: &Self) -> bool {
        self.tokens().eq(other.tokens())
    }
}

/// The token list: a value of any depth prints without recursion.
impl fmt::Debug for FOValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.tokens()).finish()
    }
}

#[cfg(test)]
mod tests;
