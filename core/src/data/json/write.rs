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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spelling {
    /// The wire's: `"unit"`, `{"<kind>":{"value":…}}` with a float as its bits
    /// and bytes in base64, `{"list":{"items":[…]}}`,
    /// `{"map":{"entries":[["k",…],…]}}` and
    /// `{"variant":{"label":"l","payload":…}}`, an absent payload `null`.
    Transport,
    /// A reader's: `null`, plain scalars, arrays, and objects whose entries
    /// are written in order, repeats included.
    User(VariantsAs, BytesAs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantsAs {
    /// `{"tag": l, "payload": p}`, the payload omitted when absent.
    Tagged,
    /// `{l: p}`, or `"l"` when the payload is absent.
    Keyed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BytesAs {
    /// An array of integers.
    Ints,
    /// A string, invalid UTF-8 replaced.
    Lossy,
    Base64,
}

/// `value` as JSON text in `spelling`.
///
/// # Panics
/// Never: writing to memory cannot fail, and `serde_json` writes UTF-8.
pub fn write<F: Formatter>(value: &FOValue, formatter: F, spelling: Spelling) -> String {
    let mut json = Json {
        out: Vec::new(),
        formatter,
        open: Vec::new(),
    };
    json.value(value, spelling)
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

/// JSON text under construction: one entry per open array or object, whether
/// its next value is its first.
struct Json<F> {
    out: Vec<u8>,
    formatter: F,
    open: Vec<(Container, bool)>,
}

#[derive(Clone, Copy)]
enum Container {
    Array,
    Object,
}

impl<F: Formatter> Json<F> {
    fn value(&mut self, value: &FOValue, spelling: Spelling) -> io::Result<()> {
        let transport = spelling == Spelling::Transport;
        let mut open: Vec<Open> = Vec::new();
        for token in value.tokens() {
            let depth = self.open.len();
            let owed = match token {
                Token::Key(key) => {
                    if transport {
                        self.open_array()?;
                        self.string(key)?;
                    } else {
                        self.key(key)?;
                    }
                    continue;
                }
                Token::List(owed) => {
                    if transport {
                        self.wrapper("list", "items")?;
                    }
                    self.open_array()?;
                    owed
                }
                Token::Map(owed) => {
                    if transport {
                        self.wrapper("map", "entries")?;
                        self.open_array()?;
                    } else {
                        self.open_object()?;
                    }
                    owed
                }
                Token::Tag(label) => {
                    self.variant(label, true, spelling)?;
                    1
                }
                Token::Bare(label) => {
                    self.variant(label, false, spelling)?;
                    0
                }
                scalar => {
                    self.scalar(scalar, spelling)?;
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

    /// A variant up to its payload, or whole when it has none.
    fn variant(&mut self, label: &str, payload: bool, spelling: Spelling) -> io::Result<()> {
        match spelling {
            Spelling::Transport => {
                self.wrapper("variant", "label")?;
                self.string(label)?;
                self.key("payload")?;
                if payload { Ok(()) } else { self.null() }
            }
            Spelling::User(VariantsAs::Tagged, _) => {
                self.open_object()?;
                self.key("tag")?;
                self.string(label)?;
                if payload { self.key("payload") } else { Ok(()) }
            }
            Spelling::User(VariantsAs::Keyed, _) if payload => {
                self.open_object()?;
                self.key(label)
            }
            Spelling::User(VariantsAs::Keyed, _) => self.string(label),
        }
    }

    fn scalar(&mut self, token: Token<&str, &[u8]>, spelling: Spelling) -> io::Result<()> {
        let Spelling::User(_, bytes) = spelling else {
            return match token {
                Token::Unit => self.string("unit"),
                Token::Bool(value) => self.boxed("bool", |json| json.bool(value)),
                Token::Int(value) => self.boxed("int", |json| json.int(value)),
                Token::Float(value) => self.boxed("float", |json| json.bits(value.get().to_bits())),
                Token::String(value) => self.boxed("string", |json| json.string(value)),
                Token::Bytes(value) => {
                    self.boxed("bytes", |json| json.string(&encode_base64(value)))
                }
                _ => unreachable!("a scalar token"),
            };
        };
        match token {
            Token::Unit => self.null(),
            Token::Bool(value) => self.bool(value),
            Token::Int(value) => self.int(value),
            Token::Float(value) => self.float(value.get()),
            Token::String(value) => self.string(value),
            Token::Bytes(value) => match bytes {
                BytesAs::Ints => {
                    self.open_array()?;
                    for byte in value {
                        self.int(i64::from(*byte))?;
                    }
                    self.close()
                }
                BytesAs::Lossy => self.string(&String::from_utf8_lossy(value)),
                BytesAs::Base64 => self.string(&encode_base64(value)),
            },
            _ => unreachable!("a scalar token"),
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
