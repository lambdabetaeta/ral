//! Bounded frame encoding and decoding shared by the `mounts` and `init` connections.

use std::borrow::Cow;
use std::fmt;

use crate::packet::LIMIT;

/// Local truncation is UTF-8-safe; received excess is refused.
pub const MAX_TEXT: usize = 1024;

const _: () = assert!(MAX_TEXT <= u16::MAX as usize);
const _: () = assert!(MAX_TEXT < LIMIT);

/// `text` as a frame carries it: over `MAX_TEXT` bytes, cut at a character boundary and marked
/// with `…`.
#[must_use]
pub fn bounded(text: &str) -> Cow<'_, str> {
    const CUT: &str = "…";
    if text.len() <= MAX_TEXT {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(format!(
            "{}{CUT}",
            &text[..text.floor_char_boundary(MAX_TEXT - CUT.len())]
        ))
    }
}

pub(crate) fn put_text(frame: &mut Vec<u8>, text: &str) {
    let text = bounded(text);
    let len = u16::try_from(text.len()).expect("bounded text fits a u16");
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(text.as_bytes());
}

/// Reads a frame front to back.
pub(crate) struct Cursor<'a> {
    protocol: &'static str,
    what: &'static str,
    len: usize,
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    pub(crate) const fn new(protocol: &'static str, what: &'static str, frame: &'a [u8]) -> Self {
        Self {
            protocol,
            what,
            len: frame.len(),
            rest: frame,
        }
    }

    const fn at(&self) -> usize {
        self.len - self.rest.len()
    }

    fn refuse(&self, at: usize, why: impl fmt::Display) -> String {
        format!(
            "the {} {} is malformed at byte {at}: {why}",
            self.protocol, self.what
        )
    }

    pub(crate) fn bad(&self, at: usize, field: &str, why: impl fmt::Display) -> String {
        self.refuse(at, format_args!("`{field}` {why}"))
    }

    fn short(&self, field: &str) -> String {
        self.bad(
            self.at(),
            field,
            format_args!("is cut short: the frame ends at byte {}", self.len),
        )
    }

    fn array<const N: usize>(&mut self, field: &str) -> Result<[u8; N], String> {
        let (head, rest) = self
            .rest
            .split_first_chunk::<N>()
            .ok_or_else(|| self.short(field))?;
        self.rest = rest;
        Ok(*head)
    }

    fn slice(&mut self, field: &str, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self
            .rest
            .split_at_checked(n)
            .ok_or_else(|| self.short(field))?;
        self.rest = rest;
        Ok(head)
    }

    pub(crate) fn byte(&mut self, field: &str) -> Result<u8, String> {
        self.array(field).map(|[byte]| byte)
    }

    pub(crate) fn u64(&mut self, field: &str) -> Result<u64, String> {
        self.array(field).map(u64::from_le_bytes)
    }

    pub(crate) fn pick<T>(
        &mut self,
        field: &str,
        known: &str,
        value: impl FnOnce(u8) -> Option<T>,
    ) -> Result<T, String> {
        let at = self.at();
        let byte = self.byte(field)?;
        value(byte).ok_or_else(|| self.bad(at, field, format_args!("is {byte}, not {known}")))
    }

    pub(crate) fn flag(&mut self, field: &str) -> Result<bool, String> {
        self.pick(field, "0 (no) or 1 (yes)", |byte| match byte {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        })
    }

    pub(crate) fn text(&mut self, field: &str) -> Result<&'a str, String> {
        let at = self.at();
        let len = usize::from(u16::from_le_bytes(self.array(field)?));
        if len > MAX_TEXT {
            return Err(self.bad(
                at,
                field,
                format_args!("declares {len} bytes of text, over the {MAX_TEXT}-byte limit"),
            ));
        }
        let start = self.at();
        let bytes = self.slice(field, len)?;
        str::from_utf8(bytes)
            .map_err(|err| self.bad(start + err.valid_up_to(), field, "is not UTF-8 from here"))
    }

    pub(crate) fn typed<T>(
        &mut self,
        field: &str,
        make: fn(String) -> Result<T, String>,
    ) -> Result<T, String> {
        let at = self.at();
        let text = self.text(field)?;
        make(text.to_owned()).map_err(|why| self.bad(at, field, format_args!("is refused: {why}")))
    }

    pub(crate) fn end<T>(self, value: T) -> Result<T, String> {
        if self.rest.is_empty() {
            Ok(value)
        } else {
            Err(self.refuse(
                self.at(),
                format_args!(
                    "a complete {} ends here, but the frame is {} bytes long",
                    self.what, self.len
                ),
            ))
        }
    }
}
