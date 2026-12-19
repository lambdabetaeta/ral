//! First-order data as JSON text, written from its tokens in one loop.
//!
//! The formatter is `serde_json`'s own, called in the order its serializer
//! calls it, and strings go through `serde_json`'s escaping, so the text is
//! the bytes serde would write for the same shape.

use crate::data::byte_encoding::encode_base64;
use crate::data::{FOValue, Token};
use serde_json::ser::Formatter;
use std::io;

/// How a value is spelled in JSON.
///
/// The public dialects share `null`, plain scalars, arrays, and ordered object
/// entries (including duplicates). They differ in how they represent variants and bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonDialect {
    /// The wire's: `"unit"`, `{"<kind>":{"value":…}}` with a float as its bits
    /// and bytes in base64, `{"list":{"items":[…]}}`,
    /// `{"map":{"entries":[["k",…],…]}}` and
    /// `{"variant":{"label":"l","payload":…}}`, an absent payload `null`.
    Transport,
    /// `to-json`'s: a variant `{"tag": l, "payload": p}`, the payload omitted
    /// when absent, and bytes the array of integers `ints-to-bytes` reads.
    Codec,
    /// `--audit`'s, legible before faithful: variants as in `Codec`, and
    /// bytes a string, invalid UTF-8 replaced.
    Legible,
    /// As a JSON reader outside ral expects, serde's external tagging: a
    /// variant `{l: p}`, or `"l"` when the payload is absent, and bytes in
    /// base64.
    Conventional,
}

/// `value` as JSON text in `dialect`.
///
/// # Panics
/// Never: writing to memory cannot fail, and `serde_json` writes UTF-8.
pub fn write<F: Formatter>(value: &FOValue, formatter: F, dialect: JsonDialect) -> String {
    let mut json = Json {
        out: Vec::new(),
        formatter,
        dialect,
        open: Vec::new(),
    };
    json.value(value)
        .expect("writing JSON to memory cannot fail");
    String::from_utf8(json.out).expect("serde_json writes UTF-8")
}

/// An open container of the value: the children it still owes, the JSON depth
/// each child leaves behind, and the depth it closes to.
struct Open {
    owed: usize,
    child: usize,
    close: usize,
}

/// JSON text under construction: one entry per open array or
/// object, whether its next value is its first.
struct Json<F> {
    out: Vec<u8>,
    formatter: F,
    dialect: JsonDialect,
    open: Vec<(Container, bool)>,
}

#[derive(Clone, Copy)]
enum Container {
    Array,
    Object,
}

impl<F: Formatter> Json<F> {
    fn value(&mut self, value: &FOValue) -> io::Result<()> {
        let mut open: Vec<Open> = Vec::new();
        for token in value.tokens() {
            let depth = self.open.len();
            let owed = match token {
                Token::Key(key) => {
                    self.entry(key)?;
                    continue;
                }
                Token::List(owed) => {
                    self.list()?;
                    owed
                }
                Token::Map(owed) => {
                    self.map()?;
                    owed
                }
                Token::Tag(label) => {
                    self.variant(label, true)?;
                    1
                }
                Token::Bare(label) => {
                    self.variant(label, false)?;
                    0
                }
                scalar => {
                    self.scalar(scalar)?;
                    0
                }
            };
            if owed > 0 {
                open.push(Open {
                    owed,
                    child: self.open.len(),
                    close: depth,
                });
                continue;
            }
            self.close_to(depth)?;
            // A finished value pays one owed child, and may finish its parent.
            while let Some(parent) = open.last_mut() {
                self.close_to(parent.child)?;
                parent.owed -= 1;
                if parent.owed > 0 {
                    break;
                }
                let close = parent.close;
                open.pop();
                self.close_to(close)?;
            }
        }
        Ok(())
    }

    /// `{"<kind>":{"<field>":`, as transport opens each kind.
    fn wrapper(&mut self, kind: &str, field: &str) -> io::Result<()> {
        self.open_object()?;
        self.key(kind)?;
        self.open_object()?;
        self.key(field)
    }

    /// A map entry up to its value: transport's is a `[key, value]` pair.
    fn entry(&mut self, key: &str) -> io::Result<()> {
        match self.dialect {
            JsonDialect::Transport => {
                self.open_array()?;
                self.string(key)
            }
            JsonDialect::Codec | JsonDialect::Legible | JsonDialect::Conventional => self.key(key),
        }
    }

    fn list(&mut self) -> io::Result<()> {
        match self.dialect {
            JsonDialect::Transport => self.wrapper("list", "items")?,
            JsonDialect::Codec | JsonDialect::Legible | JsonDialect::Conventional => {}
        }
        self.open_array()
    }

    fn map(&mut self) -> io::Result<()> {
        match self.dialect {
            JsonDialect::Transport => {
                self.wrapper("map", "entries")?;
                self.open_array()
            }
            JsonDialect::Codec | JsonDialect::Legible | JsonDialect::Conventional => {
                self.open_object()
            }
        }
    }

    /// A variant up to its payload, or whole when it has none.
    fn variant(&mut self, label: &str, payload: bool) -> io::Result<()> {
        match self.dialect {
            JsonDialect::Transport => {
                self.wrapper("variant", "label")?;
                self.string(label)?;
                self.key("payload")?;
                if payload { Ok(()) } else { self.null() }
            }
            JsonDialect::Codec | JsonDialect::Legible => {
                self.open_object()?;
                self.key("tag")?;
                self.string(label)?;
                if payload { self.key("payload") } else { Ok(()) }
            }
            JsonDialect::Conventional if payload => {
                self.open_object()?;
                self.key(label)
            }
            JsonDialect::Conventional => self.string(label),
        }
    }

    fn scalar(&mut self, token: Token<&str, &[u8]>) -> io::Result<()> {
        match (self.dialect, token) {
            (JsonDialect::Transport, Token::Unit) => self.string("unit"),
            (JsonDialect::Transport, Token::Bool(value)) => {
                self.boxed("bool", |json| json.bool(value))
            }
            (JsonDialect::Transport, Token::Int(value)) => {
                self.boxed("int", |json| json.int(value))
            }
            (JsonDialect::Transport, Token::Float(value)) => {
                self.boxed("float", |json| json.bits(value.get().to_bits()))
            }
            (JsonDialect::Transport, Token::String(value)) => {
                self.boxed("string", |json| json.string(value))
            }
            (JsonDialect::Transport, Token::Bytes(value)) => {
                self.boxed("bytes", |json| json.string(&encode_base64(value)))
            }
            (_, Token::Unit) => self.null(),
            (_, Token::Bool(value)) => self.bool(value),
            (_, Token::Int(value)) => self.int(value),
            (_, Token::Float(value)) => self.float(value.get()),
            (_, Token::String(value)) => self.string(value),
            (JsonDialect::Codec, Token::Bytes(value)) => {
                self.open_array()?;
                for byte in value {
                    self.int(i64::from(*byte))?;
                }
                self.close()
            }
            (JsonDialect::Legible, Token::Bytes(value)) => {
                self.string(&String::from_utf8_lossy(value))
            }
            (JsonDialect::Conventional, Token::Bytes(value)) => self.string(&encode_base64(value)),
            (
                _,
                Token::List(_) | Token::Map(_) | Token::Key(_) | Token::Tag(_) | Token::Bare(_),
            ) => {
                unreachable!("a scalar token")
            }
        }
    }

    /// `{"<kind>":{"value":…}}`.
    fn boxed(
        &mut self,
        kind: &str,
        value: impl FnOnce(&mut Self) -> io::Result<()>,
    ) -> io::Result<()> {
        self.wrapper(kind, "value")?;
        value(self)?;
        self.close()?;
        self.close()
    }

    fn begin(&mut self) -> io::Result<()> {
        if let Some((Container::Array, first)) = self.open.last_mut() {
            self.formatter.begin_array_value(&mut self.out, *first)?;
            *first = false;
        }
        Ok(())
    }

    fn end(&mut self) -> io::Result<()> {
        match self.open.last() {
            Some((Container::Array, _)) => self.formatter.end_array_value(&mut self.out),
            Some((Container::Object, _)) => self.formatter.end_object_value(&mut self.out),
            None => Ok(()),
        }
    }

    fn null(&mut self) -> io::Result<()> {
        self.begin()?;
        self.formatter.write_null(&mut self.out)?;
        self.end()
    }

    fn bool(&mut self, value: bool) -> io::Result<()> {
        self.begin()?;
        self.formatter.write_bool(&mut self.out, value)?;
        self.end()
    }

    fn int(&mut self, value: i64) -> io::Result<()> {
        self.begin()?;
        self.formatter.write_i64(&mut self.out, value)?;
        self.end()
    }

    fn bits(&mut self, value: u64) -> io::Result<()> {
        self.begin()?;
        self.formatter.write_u64(&mut self.out, value)?;
        self.end()
    }

    fn float(&mut self, value: f64) -> io::Result<()> {
        self.begin()?;
        self.formatter.write_f64(&mut self.out, value)?;
        self.end()
    }

    fn string(&mut self, value: &str) -> io::Result<()> {
        self.begin()?;
        serde_json::to_writer(&mut self.out, value)?;
        self.end()
    }

    fn open_array(&mut self) -> io::Result<()> {
        self.begin()?;
        self.formatter.begin_array(&mut self.out)?;
        self.open.push((Container::Array, true));
        Ok(())
    }

    fn open_object(&mut self) -> io::Result<()> {
        self.begin()?;
        self.formatter.begin_object(&mut self.out)?;
        self.open.push((Container::Object, true));
        Ok(())
    }

    fn key(&mut self, key: &str) -> io::Result<()> {
        let Some((Container::Object, first)) = self.open.last_mut() else {
            unreachable!("a key is written into an object");
        };
        self.formatter.begin_object_key(&mut self.out, *first)?;
        *first = false;
        serde_json::to_writer(&mut self.out, key)?;
        self.formatter.end_object_key(&mut self.out)?;
        self.formatter.begin_object_value(&mut self.out)
    }

    fn close(&mut self) -> io::Result<()> {
        match self.open.pop() {
            Some((Container::Array, _)) => self.formatter.end_array(&mut self.out)?,
            Some((Container::Object, _)) => self.formatter.end_object(&mut self.out)?,
            None => unreachable!("a close matches an open"),
        }
        self.end()
    }

    fn close_to(&mut self, depth: usize) -> io::Result<()> {
        while self.open.len() > depth {
            self.close()?;
        }
        Ok(())
    }
}
