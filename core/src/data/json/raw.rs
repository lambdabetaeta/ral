//! Serialization representations, never ral types.
//!
//! A data position is written from its tokens and read by an arena walk, so
//! neither serde nor the walk grows a stack with the data's depth.

use super::de::number_failure;
use super::syntax::{JsonId, JsonKind};
use super::write::{Spelling, write};
use super::{JsonDecode, JsonDocument, JsonEncode, JsonFormat, JsonRef, serialize_structural};
use crate::data::datum::Datum;
use crate::data::token::assemble;
use crate::data::{FOValue, Finite, Token, byte_encoding};
use crate::fact::{
    Count, CountRule, DataStep, DecodeCause, DecodeFailure, DecodeLength, JsonEncodeFailure,
    JsonNumberTarget, JsonShape, JsonShapeFailure, UnknownField, UnknownTag,
};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::ser::CompactFormatter;
use serde_json::value::RawValue;
use std::fmt;
use std::marker::PhantomData;

/// A data node, as its JSON text in the transport spelling.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct RawFOValue(Box<RawValue>);

impl RawFOValue {
    /// The newtype name under which the structural decoder hands over a data
    /// node's text instead of descending into it.
    pub(crate) const NODE: &str = "ral::RawFOValue";

    /// # Errors
    /// Returns the first malformed node, field or leaf, with its path.
    pub fn validate(&self) -> Result<FOValue, DecodeFailure> {
        let document = JsonDocument::parse(self.0.get().as_bytes())
            .map_err(|failure| DecodeFailure::new(DecodeCause::JsonSyntax(failure)))?;
        walk(document.root())
    }

    /// # Panics
    /// Only if the transport writer wrote text that is not one JSON value.
    #[must_use]
    pub fn from_value(value: &FOValue) -> Self {
        let text = write(value, CompactFormatter, Spelling::Transport);
        Self(RawValue::from_string(text).expect("the transport writer writes one JSON value"))
    }
}

/// A data node's text, under either newtype name.
struct Node;

impl<'de> Visitor<'de> for Node {
    type Value = RawFOValue;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a first-order value")
    }
    fn visit_str<E: de::Error>(self, text: &str) -> Result<RawFOValue, E> {
        RawValue::from_string(text.to_owned())
            .map(RawFOValue)
            .map_err(E::custom)
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<RawFOValue, D::Error> {
        Box::<RawValue>::deserialize(deserializer).map(RawFOValue)
    }
}

impl<'de> Deserialize<'de> for RawFOValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_newtype_struct(Self::NODE, Node)
    }
}

impl Serialize for FOValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RawFOValue::from_value(self).serialize(serializer)
    }
}

impl FOValue {
    /// The newtype name `FOValue`'s own serde asks for. It refuses bad data
    /// through `custom`, which panics the structural decoder, so that decoder
    /// refuses the name on every input: a graph naming `FOValue`, or a
    /// serde-through-`Datum` leaf, fails its first test, not its first bad
    /// input.
    pub(crate) const SERDE_NODE: &str = "ral::FOValue";
}

/// For serde's self-describing formats; a structural graph names
/// [`RawFOValue`] instead.
impl<'de> Deserialize<'de> for FOValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_newtype_struct(Self::SERDE_NODE, Node)?
            .validate()
            .map_err(de::Error::custom)
    }
}

impl JsonDecode for FOValue {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        walk(value)
    }
}

impl JsonEncode for FOValue {
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure> {
        Ok(serialize_structural(self, format))
    }
}

/// The value a transport node spells.
fn walk(root: JsonRef<'_, '_>) -> Result<FOValue, DecodeFailure> {
    assemble(Walk {
        root,
        next: Some(root),
        frames: Vec::new(),
    })
    .map_err(|(_, failure)| failure)
}

/// What a node may name, in declaration order.
const KINDS: [&str; 9] = [
    "unit", "bool", "int", "float", "string", "bytes", "list", "map", "variant",
];

/// A transport node's tokens, in document order.
struct Walk<'d, 'a> {
    root: JsonRef<'d, 'a>,
    /// A node to read before advancing any frame: the root, an entry's value
    /// or a payload.
    next: Option<JsonRef<'d, 'a>>,
    frames: Vec<Frame<'d>>,
}

/// An open container; `at` counts the children begun, so the one being read
/// is `at - 1`.
enum Frame<'d> {
    List {
        items: &'d [JsonId],
        at: usize,
    },
    Map {
        entries: &'d [JsonId],
        at: usize,
    },
    /// An entry's value.
    Value,
    /// A variant's payload.
    Payload,
}

impl Iterator for Walk<'_, '_> {
    type Item = Result<Token, DecodeFailure>;

    fn next(&mut self) -> Option<Self::Item> {
        let node = match self.next.take() {
            Some(node) => node,
            None => loop {
                match self.frames.last_mut()? {
                    Frame::List { items, at } => {
                        if let Some(&item) = items.get(*at) {
                            *at += 1;
                            break self.root.child(item);
                        }
                    }
                    Frame::Map { entries, at } => {
                        if let Some(&entry) = entries.get(*at) {
                            *at += 1;
                            return Some(self.entry(self.root.child(entry)));
                        }
                    }
                    Frame::Value | Frame::Payload => {}
                }
                self.frames.pop();
            },
        };
        Some(self.node(node))
    }
}

impl<'d, 'a> Walk<'d, 'a> {
    /// `failure`, found at `steps` below the node being read.
    fn fail(
        &self,
        steps: impl IntoIterator<Item = DataStep>,
        failure: DecodeFailure,
    ) -> DecodeFailure {
        let mut path = Vec::new();
        for frame in &self.frames {
            match frame {
                Frame::List { at, .. } => path.extend([
                    DataStep::Payload("list".into()),
                    DataStep::Field("items".into()),
                    DataStep::Index(Count::from(at - 1)),
                ]),
                Frame::Map { at, .. } => path.extend([
                    DataStep::Payload("map".into()),
                    DataStep::Field("entries".into()),
                    DataStep::Index(Count::from(at - 1)),
                ]),
                Frame::Value => path.push(DataStep::Index(Count::from_u64(1))),
                Frame::Payload => path.extend([
                    DataStep::Payload("variant".into()),
                    DataStep::Field("payload".into()),
                ]),
            }
        }
        path.extend(steps);
        path.extend(failure.path);
        DecodeFailure {
            path,
            cause: failure.cause,
        }
    }

    /// `["key", value]`: the key now, the value next.
    fn entry(&mut self, entry: JsonRef<'d, 'a>) -> Result<Token, DecodeFailure> {
        let JsonKind::Array(pair) = &entry.node().kind else {
            return Err(self.fail([], shape(entry, &[JsonShape::Array])));
        };
        let &[key, value] = pair.as_slice() else {
            return Err(self.fail([], length(2, pair.len())));
        };
        let key = self.root.child(key);
        let Some(key) = key.as_str() else {
            let step = DataStep::Index(Count::from_u64(0));
            return Err(self.fail([step], shape(key, &[JsonShape::String])));
        };
        self.frames.push(Frame::Value);
        self.next = Some(self.root.child(value));
        Ok(Token::Key(key.to_owned()))
    }

    /// `"unit"` or `{"<kind>": body}`: its head token, its children queued.
    fn node(&mut self, node: JsonRef<'d, 'a>) -> Result<Token, DecodeFailure> {
        let (kind, body) = match &node.node().kind {
            JsonKind::String(kind) => (kind.as_ref(), None),
            JsonKind::Object(members) => match members.as_slice() {
                [member] => (member.name.as_ref(), Some(node.child(member.value))),
                _ => return Err(self.fail([], length(1, members.len()))),
            },
            _ => {
                let expected = [JsonShape::String, JsonShape::Object];
                return Err(self.fail([], shape(node, &expected)));
            }
        };
        if !KINDS.contains(&kind) {
            return Err(self.fail(
                [],
                DecodeFailure::new(DecodeCause::UnknownTag(UnknownTag {
                    tag: kind.into(),
                    offered: KINDS.map(String::from).to_vec(),
                })),
            ));
        }
        let Some(body) = body else {
            return if kind == "unit" {
                Ok(Token::Unit)
            } else {
                Err(self.fail(
                    [],
                    DecodeFailure::new(DecodeCause::MissingPayload(kind.into())),
                ))
            };
        };
        let at = |field: &str| {
            [
                DataStep::Payload(kind.into()),
                DataStep::Field(field.into()),
            ]
        };
        match kind {
            "unit" if body.shape() == JsonShape::Null => Ok(Token::Unit),
            "unit" => {
                let step = DataStep::Payload(kind.into());
                Err(self.fail([step], shape(body, &[JsonShape::Null])))
            }
            "list" => {
                let items = self.field(body, kind, "items")?;
                let JsonKind::Array(ids) = &items.node().kind else {
                    return Err(self.fail(at("items"), shape(items, &[JsonShape::Array])));
                };
                self.frames.push(Frame::List { items: ids, at: 0 });
                Ok(Token::List(ids.len()))
            }
            "map" => {
                let entries = self.field(body, kind, "entries")?;
                let JsonKind::Array(ids) = &entries.node().kind else {
                    return Err(self.fail(at("entries"), shape(entries, &[JsonShape::Array])));
                };
                self.frames.push(Frame::Map {
                    entries: ids,
                    at: 0,
                });
                Ok(Token::Map(ids.len()))
            }
            "variant" => {
                let [label, payload] = self.fields(body, kind, ["label", "payload"])?;
                let label = label.ok_or_else(|| self.missing(kind, "label"))?;
                let Some(label) = label.as_str() else {
                    return Err(self.fail(at("label"), shape(label, &[JsonShape::String])));
                };
                match payload.filter(|payload| payload.shape() != JsonShape::Null) {
                    None => Ok(Token::Bare(label.to_owned())),
                    Some(payload) => {
                        self.frames.push(Frame::Payload);
                        self.next = Some(payload);
                        Ok(Token::Tag(label.to_owned()))
                    }
                }
            }
            scalar => {
                let value = self.field(body, kind, "value")?;
                leaf(scalar, value).map_err(|failure| self.fail(at("value"), failure))
            }
        }
    }

    /// The one field a `kind`'s body holds.
    fn field(
        &self,
        body: JsonRef<'d, 'a>,
        kind: &str,
        name: &'static str,
    ) -> Result<JsonRef<'d, 'a>, DecodeFailure> {
        let [value] = self.fields(body, kind, [name])?;
        value.ok_or_else(|| self.missing(kind, name))
    }

    /// A `kind`'s body: an object holding only `names`, each at most once.
    fn fields<const N: usize>(
        &self,
        body: JsonRef<'d, 'a>,
        kind: &str,
        names: [&'static str; N],
    ) -> Result<[Option<JsonRef<'d, 'a>>; N], DecodeFailure> {
        let fail = |cause| self.fail([DataStep::Payload(kind.into())], cause);
        let Some(members) = body.members() else {
            return Err(fail(shape(body, &[JsonShape::Object])));
        };
        let mut fields = [None; N];
        for (name, value) in members {
            let Some(slot) = names.iter().position(|known| *known == name) else {
                return Err(fail(DecodeFailure::new(DecodeCause::UnknownField(
                    UnknownField {
                        field: name.into(),
                        offered: names.map(String::from).to_vec(),
                    },
                ))));
            };
            if fields[slot].replace(value).is_some() {
                return Err(fail(DecodeFailure::new(DecodeCause::DuplicateField(
                    name.into(),
                ))));
            }
        }
        Ok(fields)
    }

    fn missing(&self, kind: &str, name: &str) -> DecodeFailure {
        let step = DataStep::Payload(kind.into());
        self.fail(
            [step],
            DecodeFailure::new(DecodeCause::MissingField(name.into())),
        )
    }
}

/// A scalar `kind`'s `value`.
fn leaf(kind: &str, value: JsonRef<'_, '_>) -> Result<Token, DecodeFailure> {
    let text = || {
        value
            .as_str()
            .ok_or_else(|| shape(value, &[JsonShape::String]))
    };
    Ok(match kind {
        "bool" => Token::Bool(
            value
                .as_bool()
                .ok_or_else(|| shape(value, &[JsonShape::Bool]))?,
        ),
        "int" => Token::Int(number(value, JsonNumberTarget::I64)?),
        "float" => Token::Float(Finite::from_bits(number(value, JsonNumberTarget::U64)?)?),
        "string" => Token::String(text()?.to_owned()),
        "bytes" => Token::Bytes(byte_encoding::decode_base64(text()?)?),
        _ => unreachable!("every other kind is a container"),
    })
}

/// A number node read as `target`, as the structural decoder reads one.
fn number<T: serde::de::DeserializeOwned>(
    value: JsonRef<'_, '_>,
    target: JsonNumberTarget,
) -> Result<T, DecodeFailure> {
    let text = value
        .number()
        .ok_or_else(|| shape(value, &[JsonShape::Number]))?;
    serde_json::from_str(text)
        .map_err(|_| DecodeFailure::new(DecodeCause::JsonNumber(number_failure(text, target))))
}

fn shape(value: JsonRef<'_, '_>, expected: &[JsonShape]) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::JsonShape(JsonShapeFailure {
        expected: expected.to_vec(),
        found: value.shape(),
    }))
}

fn length(expected: usize, got: usize) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::Length(DecodeLength {
        expected: CountRule::Exactly(Count::from(expected)),
        got: Count::from(got),
    }))
}

/// Its JSON representation is the existing first-order value alone.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent, bound(serialize = "", deserialize = ""))]
pub struct RawDatum<T> {
    pub value: RawFOValue,
    #[serde(skip)]
    marker: PhantomData<fn() -> T>,
}

impl<T> RawDatum<T> {
    pub fn new(value: RawFOValue) -> Self {
        Self {
            value,
            marker: PhantomData,
        }
    }
}

impl<T: Datum> RawDatum<T> {
    /// # Errors
    /// Returns raw leaf failures or the canonical `Datum` validation failure.
    pub fn validate(&self) -> Result<T, DecodeFailure> {
        T::decode(&self.value.validate()?)
    }
    pub fn from_datum(value: T) -> Self {
        Self::new(RawFOValue::from_value(&value.encode()))
    }
}
