//! Pure observations and validation leaves, below decoding and I/O.

use super::decode::{DecodeCause, DecodeFailure};
use crate::data::datum::{Datum, exact_keys, field, record_map};
use crate::data::{FOValue, Finite};
use crate::path::PathRules;
use crate::{label, record, variant};
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

/// A `u64` count. On the wire it is `{high, low}` 32-bit halves, since a
/// bare integer carries only `i64`.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountRule {
    Exactly(Count),
    AtLeast(Count),
    AtMost(Count),
}
variant!(CountRule { Exactly(Count): "exactly", AtLeast(Count): "at-least", AtMost(Count): "at-most" });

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

impl fmt::Display for CountRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exactly(n) => write!(f, "exactly {n}"),
            Self::AtLeast(n) => write!(f, "at least {n}"),
            Self::AtMost(n) => write!(f, "at most {n}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Projection {
    Field(String),
    Index(Count),
    Payload(String),
}
variant!(Projection { Field(String): "field", Index(Count): "index", Payload(String): "payload" });

/// A cause with the data path to where it arose, outermost projection first.
#[derive(Debug, Clone, PartialEq, Eq)]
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

record!(<C: Datum> Located<C> { path: "path", cause: "cause" });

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    Int(i64),
    Float(Finite),
}
variant!(Number { Int(i64): "int", Float(Finite): "float" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum IntOrFloat {
    Int,
    Float,
}
label!(IntOrFloat);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum NumberFault {
    Syntax,
    OutOfRange,
    NonFinite,
}
label!(NumberFault);

impl NumberFault {
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::Syntax => "invalid numeric syntax",
            Self::OutOfRange => "number is out of range",
            Self::NonFinite => "number is not finite",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ValueShape {
    Unit,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List,
    Map,
    Variant,
    Block,
    Handle,
}
label!(ValueShape);

impl ValueShape {
    #[must_use]
    pub(super) fn describe(self) -> &'static str {
        match self {
            Self::Unit => "()",
            Self::Bool => "a boolean",
            Self::Int => "an integer",
            Self::Float => "a float",
            Self::String => "a string",
            Self::Bytes => "bytes",
            Self::List => "a list",
            Self::Map => "a record",
            Self::Variant => "a tag",
            Self::Block => "a block",
            Self::Handle => "a handle",
        }
    }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Unit,
    Bool(bool),
    Int(i64),
    Float(Finite),
    Text(TextPreview),
    Bytes,
    List,
    Map,
    Variant(String),
    Block,
    Handle,
}
variant!(Found {
    Unit: "unit", Bool(bool): "bool", Int(i64): "int", Float(Finite): "float",
    Text(TextPreview): "text", Bytes: "bytes", List: "list", Map: "map",
    Variant(String): "variant", Block: "block", Handle: "handle",
});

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

    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Unit => "()".into(),
            Self::Bool(b) => format!("the boolean {b}"),
            Self::Int(n) => format!("the integer {n}"),
            Self::Float(n) => format!("the float {n}"),
            Self::Text(p) => format!(
                "the string {:?}{}",
                p.preview(),
                if p.truncated() { "…" } else { "" }
            ),
            Self::Bytes => "bytes".into(),
            Self::List => "a list".into(),
            Self::Map => "a record".into(),
            Self::Variant(tag) => format!("the tag {tag:?}"),
            Self::Block => "a block".into(),
            Self::Handle => "a handle".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DataHead {
    Unit,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List,
    Map,
    Record,
    Variant,
    Thunk,
    Handle,
}
label!(DataHead);

impl DataHead {
    #[must_use]
    fn describe(self) -> &'static str {
        match self {
            Self::Unit => "()",
            Self::Bool => "a boolean",
            Self::Int => "an integer",
            Self::Float => "a float",
            Self::String => "a string",
            Self::Bytes => "bytes",
            Self::List => "a list",
            Self::Map => "a map",
            Self::Record => "a record",
            Self::Variant => "a tag",
            Self::Thunk => "a block",
            Self::Handle => "a handle",
        }
    }
}

fn alternatives(items: &[&str]) -> String {
    match items {
        [] => "no value".into(),
        [only] => (*only).into(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expected {
    Shape(ValueShape),
    AnyOf(Vec<ValueShape>),
    Record(Vec<String>),
    Tags(Vec<String>),
    StringLiterals(Vec<String>),
    Kind {
        heads: Vec<DataHead>,
        deep: bool,
    },
    /// A block where a bare builtin was given.
    BlockNotBuiltin(String),
}
variant!(Expected {
    Shape(ValueShape): "shape", AnyOf(Vec<ValueShape>): "any-of", Record(Vec<String>): "record",
    Tags(Vec<String>): "tags", StringLiterals(Vec<String>): "string-literals",
    Kind { heads: "heads", deep: "deep" }: "kind",
    BlockNotBuiltin(String): "block-not-builtin",
});

impl Expected {
    #[must_use]
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Shape(shape) => shape.describe().into(),
            Self::AnyOf(shapes) => alternatives(
                &shapes
                    .iter()
                    .map(|shape| shape.describe())
                    .collect::<Vec<_>>(),
            ),
            Self::Record(fields) if fields.is_empty() => "a record with no fields".into(),
            Self::Record(fields) => format!(
                "a record with fields {}",
                fields
                    .iter()
                    .map(|field| format!("{field:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Tags(tags) => format!(
                "one of the tags {}",
                tags.iter()
                    .map(|tag| format!("{tag:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::StringLiterals(texts) => format!(
                "one of {}",
                texts
                    .iter()
                    .map(|s| format!("{s:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Kind { heads, deep } => {
                let heads =
                    alternatives(&heads.iter().map(|head| head.describe()).collect::<Vec<_>>());
                if *deep {
                    format!("{heads}, with no blocks or handles at any depth")
                } else {
                    heads
                }
            }
            Self::BlockNotBuiltin(name) => format!(
                "a block, not the builtin `{name}`; wrap it as `{{ |args| {name} ...$args }}`"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum NumberOrText {
    Number,
    Text,
}
label!(NumberOrText);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ReservedVar {
    Pwd,
    Oldpwd,
}
label!(ReservedVar);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum EntryNameFailure {
    Empty,
    Dots,
    Separator,
    Stream,
}
label!(EntryNameFailure);

impl EntryNameFailure {
    #[must_use]
    pub(super) fn describe(self) -> &'static str {
        match self {
            Self::Empty => "an entry name cannot be empty",
            Self::Dots => "an entry name cannot be . or ..",
            Self::Separator => "an entry name cannot contain a path separator",
            Self::Stream => "an entry name cannot name a Windows stream",
        }
    }
}

variant!(PathRules {
    Posix: "posix",
    Windows: "windows"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utf8Failure {
    pub valid_up_to: Count,
    pub error_len: Option<Count>,
}
record!(Utf8Failure {
    valid_up_to: "valid-up-to",
    error_len: "error-len"
});

impl Utf8Failure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self.error_len {
            Some(n) => format!(
                "invalid UTF-8 at byte {} ({})",
                self.valid_up_to,
                crate::text::plural(n.to_u64(), "invalid byte")
            ),
            None => format!("incomplete UTF-8 at byte {}", self.valid_up_to),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexFailure {
    pub pattern: String,
    pub cause: RegexCause,
}
record!(RegexFailure {
    pattern: "pattern",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegexCause {
    Syntax(String),
    CompiledTooBig(Count),
    GrepCompiler(String),
    Unclassified(String),
}
variant!(RegexCause {
    Syntax(String): "syntax", CompiledTooBig(Count): "compiled-too-big",
    GrepCompiler(String): "grep-compiler", Unclassified(String): "unclassified",
});

impl RegexCause {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Syntax(detail) => format!("regex syntax: {detail}"),
            Self::CompiledTooBig(limit) => format!("compiled regex exceeds {limit} bytes"),
            Self::GrepCompiler(detail) => format!("grep regex compiler: {detail}"),
            Self::Unclassified(detail) => format!("regex compiler: {detail}"),
        }
    }
}

impl RegexFailure {
    #[must_use]
    pub(super) fn describe(&self) -> String {
        format!(
            "invalid regex {:?}: {}",
            self.pattern,
            self.cause.describe()
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonCategory {
    Syntax,
    Eof,
}
label!(JsonCategory);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonSyntaxFailure {
    pub class: JsonCategory,
    pub line: Count,
    pub column: Count,
    pub detail: String,
}
record!(JsonSyntaxFailure {
    class: "class",
    line: "line",
    column: "column",
    detail: "detail"
});

impl JsonSyntaxFailure {
    pub(crate) fn parser_detail(error: &serde_json::Error) -> String {
        let detail = error.to_string();
        let suffix = format!(" at line {} column {}", error.line(), error.column());
        detail.strip_suffix(&suffix).unwrap_or(&detail).into()
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "JSON {} at line {}, column {}: {}",
            match self.class {
                JsonCategory::Syntax => "syntax error",
                JsonCategory::Eof => "ended unexpectedly",
            },
            self.line,
            self.column,
            self.detail
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum;

    #[test]
    fn count_retains_every_u64_bit() {
        for n in [0, i64::MAX.unsigned_abs(), 1_u64 << 63, u64::MAX] {
            let count = Count::from_u64(n);
            assert_eq!(count.to_u64(), n);
            assert_eq!(Count::decode(&count.encode()).unwrap().to_u64(), n);
        }
        assert_eq!(
            Count::from_u64(1_u64 << 63).encode(),
            record_map(vec![
                ("high".into(), 0x8000_0000_u32.encode()),
                ("low".into(), 0_u32.encode()),
            ])
        );
    }

    #[test]
    fn shared_tags_keep_runtime_shapes_distinct_from_checker_heads() {
        assert_eq!(
            DataHead::Thunk.encode(),
            crate::data::datum::tag("thunk", None)
        );
        assert_eq!(
            ValueShape::String.encode(),
            crate::data::datum::tag("string", None)
        );
        let text = Found::Text(TextPreview::new("text"));
        assert_eq!(crate::data::datum::untag(&text.encode()).unwrap().0, "text");
        let expectations = [
            Expected::Shape(ValueShape::String),
            Expected::AnyOf(vec![ValueShape::Int, ValueShape::Float]),
            Expected::Record(vec!["field".into()]),
            Expected::Tags(vec!["tag".into()]),
            Expected::StringLiterals(vec!["minimal".into(), "readline".into()]),
            Expected::Kind {
                heads: vec![DataHead::Map, DataHead::Record, DataHead::Thunk],
                deep: true,
            },
            Expected::BlockNotBuiltin("length".into()),
        ];
        for expected in expectations {
            assert_eq!(Expected::decode(&expected.clone().encode()), Ok(expected));
        }
        assert_eq!(DataHead::Thunk.describe(), "a block");
        assert_eq!(
            Expected::Kind {
                heads: vec![DataHead::Map, DataHead::Record, DataHead::Thunk],
                deep: true,
            }
            .describe(),
            "a map, a record or a block, with no blocks or handles at any depth"
        );
    }

    #[test]
    fn text_preview_counts_unicode_scalars_without_an_ellipsis() {
        for n in [0, 23, 24, 25] {
            let preview = TextPreview::new(&"🦀".repeat(n));
            assert_eq!(preview.preview(), "🦀".repeat(n.min(24)));
            assert_eq!(preview.truncated(), n > 24);
            assert_eq!(TextPreview::decode(&preview.clone().encode()), Ok(preview));
        }
    }

    #[test]
    fn text_preview_decode_refuses_what_new_never_builds() {
        let encoded = |preview: String, truncated: bool| {
            record_map(vec![
                ("preview".into(), preview.encode()),
                ("truncated".into(), truncated.encode()),
            ])
        };
        for (preview, truncated, expected) in [
            (
                "x".repeat(25),
                false,
                CountRule::AtMost(Count::from_u64(24)),
            ),
            (
                "x".repeat(23),
                true,
                CountRule::Exactly(Count::from_u64(24)),
            ),
        ] {
            let got = Count::from(preview.len());
            let failure = TextPreview::decode(&encoded(preview, truncated)).unwrap_err();
            assert_eq!(failure.path, [Projection::Field("preview".into())]);
            assert_eq!(*failure.cause, DecodeCause::Length { expected, got });
        }
    }
}
