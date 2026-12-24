//! Shared data types for failure diagnostics.

use super::decode::{DecodeCause, DecodeFailure};
use crate::data::datum::{Datum, exact_keys, field, record_map};
use crate::data::{FOValue, Finite};
use crate::text::plural;
use crate::ty::Head;
use std::fmt;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum PinnedBinary {
    Ral,
    Bwrap,
}

/// A `u64` count encoded as `{high, low}` 32-bit halves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count(u64);

impl Datum for Count {
    fn encode(self) -> FOValue {
        let [a, b, c, d, e, f, g, h] = self.0.to_be_bytes();
        record_map(vec![
            ("high".into(), u32::from_be_bytes([a, b, c, d]).encode()),
            ("low".into(), u32::from_be_bytes([e, f, g, h]).encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["high", "low"])?;
        let high: u32 = field(v, "high")?;
        let low: u32 = field(v, "low")?;
        Ok(Self((u64::from(high) << 32) | u64::from(low)))
    }
}

impl Count {
    #[must_use]
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn to_u64(self) -> u64 {
        self.0
    }
}

impl From<u64> for Count {
    fn from(value: u64) -> Self {
        Self::from_u64(value)
    }
}

impl From<usize> for Count {
    fn from(value: usize) -> Self {
        Self::from_u64(u64::try_from(value).expect("supported hosts have at most 64-bit indices"))
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_u64().fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum CountRule {
    #[error("exactly {0}")]
    Exactly(Count),
    #[error("at least {0}")]
    AtLeast(Count),
    #[error("at most {0}")]
    AtMost(Count),
}

impl CountRule {
    #[must_use]
    pub const fn admits(self, got: Count) -> bool {
        match self {
            Self::Exactly(n) => got.to_u64() == n.to_u64(),
            Self::AtLeast(n) => got.to_u64() >= n.to_u64(),
            Self::AtMost(n) => got.to_u64() <= n.to_u64(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum Projection {
    Field(String),
    Index(Count),
    Payload(String),
}

/// A cause and its data path, outermost projection first.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct Located<C> {
    pub path: Vec<Projection>,
    pub cause: C,
}

impl<C> Located<C> {
    /// Prepend the projection under which this failure arose.
    #[must_use]
    pub fn at(mut self, projection: Projection) -> Self {
        self.path.insert(0, projection);
        self
    }

    #[must_use]
    pub fn field(self, key: impl Into<String>) -> Self {
        self.at(Projection::Field(key.into()))
    }

    #[must_use]
    pub fn index(self, index: Count) -> Self {
        self.at(Projection::Index(index))
    }

    #[must_use]
    pub fn payload(self, tag: impl Into<String>) -> Self {
        self.at(Projection::Payload(tag.into()))
    }

    #[must_use]
    pub fn map<D>(self, f: impl FnOnce(C) -> D) -> Located<D> {
        Located {
            path: self.path,
            cause: f(self.cause),
        }
    }
}

pub(super) fn write_path(path: &[Projection], f: &mut impl fmt::Write) -> fmt::Result {
    for projection in path {
        match projection {
            Projection::Field(key) => write!(f, "field {key:?}: ")?,
            Projection::Index(index) => write!(f, "element {index}: ")?,
            Projection::Payload(tag) => write!(f, "tag {tag:?}: ")?,
        }
    }
    Ok(())
}

impl<C: fmt::Display> fmt::Display for Located<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_path(&self.path, f)?;
        self.cause.fmt(f)
    }
}

impl<C: fmt::Debug + fmt::Display> std::error::Error for Located<C> {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum Number {
    #[error("{0}")]
    Int(i64),
    #[error("{0}")]
    Float(Finite),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum IntOrFloat {
    Int,
    Float,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum NumberFault {
    #[error("invalid numeric syntax")]
    Syntax,
    #[error("number is out of range")]
    OutOfRange,
    #[error("number is not finite")]
    NonFinite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum ValueShape {
    #[error("()")]
    Unit,
    #[error("a boolean")]
    Bool,
    #[error("an integer")]
    Int,
    #[error("a float")]
    Float,
    #[error("a string")]
    String,
    #[error("bytes")]
    Bytes,
    #[error("a list")]
    List,
    #[error("a record")]
    Map,
    #[error("a tag")]
    Variant,
    #[error("a block")]
    Block,
    #[error("a handle")]
    Handle,
}

/// The first [`PREVIEW_CHARS`] scalars of a text, and whether more followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPreview {
    preview: String,
    truncated: bool,
}

const PREVIEW_CHARS: usize = 24;

impl TextPreview {
    #[must_use]
    pub fn new(text: &str) -> Self {
        let mut chars = text.chars();
        let preview = chars.by_ref().take(PREVIEW_CHARS).collect();
        Self {
            preview,
            truncated: chars.next().is_some(),
        }
    }

    #[must_use]
    pub fn preview(&self) -> &str {
        &self.preview
    }

    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }
}

impl Datum for TextPreview {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("preview".into(), self.preview.encode()),
            ("truncated".into(), self.truncated.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["preview", "truncated"])?;
        let preview: String = field(v, "preview")?;
        let truncated: bool = field(v, "truncated")?;
        let got = Count::from(preview.chars().count());
        let limit = Count::from(PREVIEW_CHARS);
        let expected = if truncated {
            CountRule::Exactly(limit)
        } else {
            CountRule::AtMost(limit)
        };
        if expected.admits(got) {
            Ok(Self { preview, truncated })
        } else {
            Err(DecodeFailure::new(DecodeCause::Length { expected, got }).field("preview"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Found {
    #[error("()")]
    Unit,
    #[error("the boolean {0}")]
    Bool(bool),
    #[error("the integer {0}")]
    Int(i64),
    #[error("the float {0}")]
    Float(Finite),
    #[error("the string {:?}{}", .0.preview, if .0.truncated { "…" } else { "" })]
    Text(TextPreview),
    #[error("bytes")]
    Bytes,
    #[error("a list")]
    List,
    #[error("a record")]
    Map,
    #[error("the tag {0:?}")]
    Variant(String),
    #[error("a block")]
    Block,
    #[error("a handle")]
    Handle,
}

impl Found {
    #[must_use]
    pub fn of(value: &FOValue) -> Self {
        match value {
            FOValue::Unit => Self::Unit,
            FOValue::Bool { value } => Self::Bool(*value),
            FOValue::Int { value } => Self::Int(*value),
            FOValue::Float { value } => Self::Float(*value),
            FOValue::String { value } => Self::Text(TextPreview::new(value)),
            FOValue::Bytes { .. } => Self::Bytes,
            FOValue::List { .. } => Self::List,
            FOValue::Map { .. } => Self::Map,
            FOValue::Variant { label, .. } => Self::Variant(label.clone()),
        }
    }
}

fn alternatives(items: &[impl fmt::Display]) -> String {
    let items: Vec<_> = items.iter().map(ToString::to_string).collect();
    match &items[..] {
        [] => "no value".into(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// `rule`'s count of `noun`s.
pub(super) fn counted(rule: CountRule, noun: &str) -> String {
    match rule {
        CountRule::Exactly(n) => plural(n.to_u64(), noun),
        CountRule::AtLeast(n) => format!("at least {}", plural(n.to_u64(), noun)),
        CountRule::AtMost(n) => format!("at most {}", plural(n.to_u64(), noun)),
    }
}

/// The names in double quotes, after commas.
pub(super) fn quoted(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("{name:?}")).collect();
    names.join(", ")
}

/// A kebab-case label as words.
pub(super) fn words(label: impl Into<&'static str>) -> String {
    label.into().replace('-', " ")
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Expected {
    #[error("{0}")]
    Shape(ValueShape),
    #[error("a record with {}", if .0.is_empty() { "no fields".into() } else { format!("fields {}", quoted(.0)) })]
    Record(Vec<String>),
    #[error("one of the tags {}", quoted(.0))]
    Tags(Vec<String>),
    #[error("one of {}", quoted(.0))]
    StringLiterals(Vec<String>),
    #[error(
        "{}{}", alternatives(.heads),
        if *.deep { ", with no blocks or handles at any depth" } else { "" }
    )]
    Kind { heads: Vec<Head>, deep: bool },
    /// A block where a bare builtin was given.
    #[error("a block, not the builtin `{0}`; wrap it as `{{ |args| {0} ...$args }}`")]
    BlockNotBuiltin(String),
}

impl From<ValueShape> for Expected {
    fn from(shape: ValueShape) -> Self {
        Self::Shape(shape)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum EntryNameFailure {
    #[error("an entry name cannot be empty")]
    Empty,
    #[error("an entry name cannot be . or ..")]
    Dots,
    #[error("an entry name cannot contain a path separator")]
    Separator,
    #[error("an entry name cannot name a Windows stream")]
    Stream,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{}", utf8(*.valid_up_to, *.error_len))]
pub struct Utf8Failure {
    pub valid_up_to: Count,
    pub error_len: Option<Count>,
}

impl From<std::str::Utf8Error> for Utf8Failure {
    fn from(error: std::str::Utf8Error) -> Self {
        Self {
            valid_up_to: error.valid_up_to().into(),
            error_len: error.error_len().map(Into::into),
        }
    }
}

fn utf8(at: Count, invalid: Option<Count>) -> String {
    match invalid {
        Some(n) => format!(
            "invalid UTF-8 at byte {at} ({})",
            plural(n.to_u64(), "invalid byte")
        ),
        None => format!("incomplete UTF-8 at byte {at}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("invalid regex {pattern:?}: {cause}")]
pub struct RegexFailure {
    pub pattern: String,
    pub cause: RegexCause,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RegexCause {
    #[error("regex syntax: {0}")]
    Syntax(String),
    #[error("compiled regex exceeds {0} bytes")]
    CompiledTooBig(Count),
    #[error("grep regex compiler: {0}")]
    GrepCompiler(String),
    #[error("regex compiler: {0}")]
    Unclassified(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum JsonCategory {
    #[error("syntax error")]
    Syntax,
    #[error("ended unexpectedly")]
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("JSON {class} at line {line}, column {column}: {detail}")]
pub struct JsonSyntaxFailure {
    pub class: JsonCategory,
    pub line: Count,
    pub column: Count,
    pub detail: String,
}

impl JsonSyntaxFailure {
    pub(crate) fn parser_detail(error: &serde_json::Error) -> String {
        let detail = error.to_string();
        let suffix = format!(" at line {} column {}", error.line(), error.column());
        detail.strip_suffix(&suffix).unwrap_or(&detail).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum;

    #[test]
    fn count_retains_every_u64_bit() {
        for n in [0, i64::MAX.unsigned_abs(), 1_u64 << 63, u64::MAX] {
            assert_eq!(Count::decode(&Count::from_u64(n).encode()), Ok(n.into()));
        }
    }

    #[test]
    fn a_kind_is_described_by_its_heads_and_depth() {
        let kind = Expected::Kind {
            heads: vec![Head::Map, Head::Record, Head::Thunk],
            deep: true,
        };
        assert_eq!(
            kind.to_string(),
            "a map, a record or a block, with no blocks or handles at any depth"
        );
    }

    #[test]
    fn a_text_preview_keeps_twenty_four_characters_and_refuses_any_other_cut() {
        for n in [0, 23, 24, 25] {
            let preview = TextPreview::new(&"🦀".repeat(n));
            assert_eq!(preview.preview(), "🦀".repeat(n.min(24)));
            assert_eq!(preview.truncated(), n > 24);
            assert_eq!(TextPreview::decode(&preview.clone().encode()), Ok(preview));
        }
        for (length, truncated, expected) in [
            (25, false, CountRule::AtMost(24u64.into())),
            (23, true, CountRule::Exactly(24u64.into())),
        ] {
            let encoded = record_map(vec![
                ("preview".into(), "x".repeat(length).encode()),
                ("truncated".into(), truncated.encode()),
            ]);
            let got = length.into();
            assert_eq!(
                TextPreview::decode(&encoded),
                Err(DecodeFailure::new(DecodeCause::Length { expected, got }).field("preview"))
            );
        }
    }
}
