//! Structured decoding and JSON encoding failures; no I/O or enclosing reasons.

use super::host::{HostCause, HostFailure};
use super::shared::{
    Count, CountRule, DataStep, EntryNameFailure, JsonSyntaxFailure, RegexFailure, ReservedVar,
    ShapeFailure, UnexpectedPayload, UnknownField, UnknownTag,
};
use crate::fact::{Decision, Resource};
use crate::path::PathRules;
use crate::{label, record, variant};
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeFailure {
    pub path: Vec<DataStep>,
    pub cause: Box<DecodeCause>,
}
record!(DecodeFailure {
    path: "path",
    cause: "cause"
});

impl DecodeFailure {
    #[must_use]
    pub fn new(cause: DecodeCause) -> Self {
        Self {
            path: Vec::new(),
            cause: Box::new(cause),
        }
    }

    #[must_use]
    pub fn at(mut self, step: DataStep) -> Self {
        self.path.insert(0, step);
        self
    }

    #[must_use]
    pub fn field(self, key: impl Into<String>) -> Self {
        self.at(DataStep::Field(key.into()))
    }

    #[must_use]
    pub fn index(self, index: Count) -> Self {
        self.at(DataStep::Index(index))
    }

    #[must_use]
    pub fn payload(self, tag: impl Into<String>) -> Self {
        self.at(DataStep::Payload(tag.into()))
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!("{self}")
    }
}

pub(super) fn write_path(path: &[DataStep], f: &mut impl fmt::Write) -> fmt::Result {
    for step in path {
        match step {
            DataStep::Field(key) => write!(f, "field {key:?}: ")?,
            DataStep::Index(index) => write!(f, "element {index}: ")?,
            DataStep::Payload(tag) => write!(f, "tag {tag:?}: ")?,
        }
    }
    Ok(())
}

impl fmt::Display for DecodeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_path(&self.path, f)?;
        f.write_str(&self.cause.describe())
    }
}

impl std::error::Error for DecodeFailure {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DecodeIntegerTarget {
    Byte,
    FailureStatus,
    I32,
    U32,
    U64,
    Usize,
}
label!(DecodeIntegerTarget);

impl DecodeIntegerTarget {
    #[must_use]
    fn describe(self) -> &'static str {
        match self {
            Self::Byte => "a byte (0..=255)",
            Self::FailureStatus => "a failure status (1..=255)",
            Self::I32 => "an i32 (-2147483648..=2147483647)",
            Self::U32 => "a u32 (0..=4294967295)",
            Self::U64 => "a non-negative integer",
            Self::Usize => "a non-negative integer this host can index",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonShape {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}
label!(JsonShape);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonNumberTarget {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
}
label!(JsonNumberTarget);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonNumberFault {
    NotIntegerRepresentation,
    OutOfRange,
    NonFinite,
}
label!(JsonNumberFault);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonStringFailure {
    BorrowedRequired,
}
label!(JsonStringFailure);

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::enum_variant_names,
    reason = "names mirror base64::DecodeError variants and their wire labels"
)]
pub enum Base64Failure {
    InvalidByte { index: Count, byte: u8 },
    InvalidLength(Count),
    InvalidLastSymbol { index: Count, byte: u8 },
    InvalidPadding,
}
variant!(Base64Failure {
    InvalidByte { index: "index", byte: "byte" }: "invalid-byte",
    InvalidLength(Count): "invalid-length",
    InvalidLastSymbol { index: "index", byte: "byte" }: "invalid-last-symbol",
    InvalidPadding: "invalid-padding",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum OsStringPlatform {
    Unix,
    Windows,
}
label!(OsStringPlatform);

impl OsStringPlatform {
    fn describe(self) -> &'static str {
        match self {
            Self::Unix => "Unix",
            Self::Windows => "Windows",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LexicalPathFailure {
    Relative,
    MalformedRoot,
    MoreThanRoot,
    EntryName(EntryNameFailure),
    ParentInPosition,
    NonCanonicalPosition,
    NotWorkingDirectory(PathRules),
}
variant!(LexicalPathFailure {
    Relative: "relative",
    MalformedRoot: "malformed-root",
    MoreThanRoot: "more-than-root",
    EntryName(EntryNameFailure): "entry-name",
    ParentInPosition: "parent-in-position",
    NonCanonicalPosition: "non-canonical-position",
    NotWorkingDirectory(PathRules): "not-working-directory",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceDecodeFailure {
    NonDirectorySpine,
    PositionMismatch { assembled: String, claimed: String },
}
variant!(TraceDecodeFailure {
    NonDirectorySpine: "non-directory-spine",
    PositionMismatch { assembled: "assembled", claimed: "claimed" }: "position-mismatch",
});

/// Which kind of row a marshalled image holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RowKind {
    Env,
    List,
    Map,
}
label!(RowKind);

impl RowKind {
    #[must_use]
    const fn describe(self) -> &'static str {
        match self {
            Self::Env => "an environment row",
            Self::List => "a list row",
            Self::Map => "a map row",
        }
    }
}

/// Why a named row cannot be used where it is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowDefect {
    /// Rows are read in order; this one is written after the naming row.
    /// Holds the count of rows written before the naming row.
    Forward(Count),
    /// The image holds this many rows, none of them the one named.
    Absent(Count),
    /// The named row holds a different kind of node than the reference expects.
    Kind { expected: RowKind, found: RowKind },
}
variant!(RowDefect {
    Forward(Count): "forward",
    Absent(Count): "absent",
    Kind { expected: "expected", found: "found" }: "kind",
});

/// Which of a type graph's two node arrays an index names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum NodeSort {
    Value,
    Computation,
}
label!(NodeSort);

impl NodeSort {
    const fn noun(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Computation => "computation",
        }
    }
}

/// The sort of a type variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum VarSort {
    Value,
    Computation,
    Row,
}
label!(VarSort);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeCause {
    Shape(ShapeFailure),
    MissingField(String),
    UnknownField(UnknownField),
    DuplicateField(String),
    UnknownTag(UnknownTag),
    MissingPayload(String),
    UnexpectedPayload(UnexpectedPayload),
    IntegerRange {
        value: i64,
        target: DecodeIntegerTarget,
    },
    Length {
        expected: CountRule,
        got: Count,
    },
    CheckDecision {
        resource: Resource,
        decision: Decision,
    },
    Regex(RegexFailure),
    JsonShape {
        expected: Vec<JsonShape>,
        found: JsonShape,
    },
    JsonNumber {
        text: String,
        target: JsonNumberTarget,
        cause: JsonNumberFault,
    },
    JsonMapKey {
        text: String,
        lexeme: String,
        target: JsonNumberTarget,
    },
    JsonString(JsonStringFailure),
    JsonSyntax(JsonSyntaxFailure),
    Base64(Base64Failure),
    FiniteBits(Count),
    OsStringPlatform {
        expected: OsStringPlatform,
        found: OsStringPlatform,
    },
    Path {
        /// Escaped native spelling, including quotes.
        shown: String,
        cause: LexicalPathFailure,
    },
    Trace(TraceDecodeFailure),
    ReservedEnvironment {
        name: String,
        reserved: ReservedVar,
    },
    DurationOverflow {
        seconds: Count,
        nanos: u32,
    },
    /// A captured stream keeping more bytes than it claims were written.
    CaptureOverrun {
        kept: Count,
        total: Count,
    },
    /// A session's launch-ceiling grant offset exceeds its grant stack length.
    CeilingOverrun {
        ceiling_len: Count,
        grants: Count,
    },
    UnresolvedRow {
        row: Count,
        defect: RowDefect,
    },
    UnknownBuiltin(String),
    /// A partial builtin whose supplied arguments are empty or saturate its arity.
    SaturatedBuiltin {
        name: String,
        arity: Count,
        supplied: Count,
    },
    /// A JSON document nests deeper than this many levels.
    TooDeep(Count),
    /// A field that sorts before the one preceding it.
    UnorderedField(String),
    /// A recursive group's member index beyond the group.
    RecIndex {
        index: Count,
        members: Count,
    },
    /// A type graph's node index beyond its nodes of that sort.
    DanglingNode {
        sort: NodeSort,
        id: Count,
        nodes: Count,
    },
    /// A node on a type cycle that passes through no list, map, record or variant.
    UnguardedCycle {
        sort: NodeSort,
        id: Count,
    },
    /// A type variable a graph describes twice.
    VariableConflict {
        sort: VarSort,
        var: Count,
    },
    /// A definition whose schemes and pattern bind different names.
    SchemeNames {
        bound: Vec<String>,
        schemed: Vec<String>,
    },
    Host(Box<HostFailure>),
}
variant!(DecodeCause {
    Shape(ShapeFailure): "shape",
    MissingField(String): "missing-field",
    UnknownField(UnknownField): "unknown-field",
    DuplicateField(String): "duplicate-field",
    UnknownTag(UnknownTag): "unknown-tag",
    MissingPayload(String): "missing-payload",
    UnexpectedPayload(UnexpectedPayload): "unexpected-payload",
    IntegerRange { value: "value", target: "target" }: "integer-range",
    Length { expected: "expected", got: "got" }: "length",
    CheckDecision { resource: "resource", decision: "decision" }: "check-decision",
    Regex(RegexFailure): "regex",
    JsonShape { expected: "expected", found: "found" }: "json-shape",
    JsonNumber { text: "text", target: "target", cause: "cause" }: "json-number",
    JsonMapKey { text: "text", lexeme: "lexeme", target: "target" }: "json-map-key",
    JsonString(JsonStringFailure): "json-string",
    JsonSyntax(JsonSyntaxFailure): "json-syntax",
    Base64(Base64Failure): "base64",
    FiniteBits(Count): "finite-bits",
    OsStringPlatform { expected: "expected", found: "found" }: "os-string-platform",
    Path { shown: "shown", cause: "cause" }: "path",
    Trace(TraceDecodeFailure): "trace",
    ReservedEnvironment { name: "name", reserved: "reserved" }: "reserved-environment",
    DurationOverflow { seconds: "seconds", nanos: "nanos" }: "duration-overflow",
    CaptureOverrun { kept: "kept", total: "total" }: "capture-overrun",
    CeilingOverrun { ceiling_len: "ceiling-len", grants: "grants" }: "ceiling-overrun",
    UnresolvedRow { row: "row", defect: "defect" }: "unresolved-row",
    UnknownBuiltin(String): "unknown-builtin",
    SaturatedBuiltin { name: "name", arity: "arity", supplied: "supplied" }: "saturated-builtin",
    TooDeep(Count): "too-deep",
    UnorderedField(String): "unordered-field",
    RecIndex { index: "index", members: "members" }: "rec-index",
    DanglingNode { sort: "sort", id: "id", nodes: "nodes" }: "dangling-node",
    UnguardedCycle { sort: "sort", id: "id" }: "unguarded-cycle",
    VariableConflict { sort: "sort", var: "var" }: "variable-conflict",
    SchemeNames { bound: "bound", schemed: "schemed" }: "scheme-names",
    Host(Box<HostFailure>): "host",
});

impl DecodeCause {
    pub fn host<C: HostCause>(cause: &C) -> Self {
        Self::Host(Box::new(HostFailure::of(cause)))
    }

    #[must_use]
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Shape(s) => s.describe(),
            Self::MissingField(field) => format!("missing field {field:?}"),
            Self::UnknownField(u) => {
                let near =
                    crate::text::near_names(&u.field, u.offered.iter().map(String::as_str), 1);
                match near.first() {
                    Some(key) => format!("unknown field {:?}: did you mean {key:?}?", u.field),
                    None => format!(
                        "unknown field {:?}; expected {}",
                        u.field,
                        u.offered
                            .iter()
                            .map(|name| format!("{name:?}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                }
            }
            Self::DuplicateField(field) => format!("field {field:?} given twice"),
            Self::UnknownTag(u) => format!(
                "unknown tag {:?}; expected {}",
                u.tag,
                u.offered
                    .iter()
                    .map(|name| format!("{name:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::MissingPayload(tag) => format!("tag {tag:?} requires a value"),
            Self::UnexpectedPayload(u) => {
                format!("tag {:?} takes no value, got {}", u.tag, u.found.describe())
            }
            Self::IntegerRange { value, target } => format!("{value} is not {}", target.describe()),
            Self::Length { expected, got } => format!("expected a length of {expected}, got {got}"),
            Self::CheckDecision { resource, decision } => format!(
                "a `{}` check is never `{}`",
                <&str>::from(*resource),
                <&str>::from(*decision)
            ),
            Self::Regex(c) => c.describe(),
            Self::JsonShape { expected, found } => format!(
                "expected JSON {}, got {}",
                expected
                    .iter()
                    .map(|s| <&str>::from(*s))
                    .collect::<Vec<_>>()
                    .join(" or "),
                <&str>::from(*found)
            ),
            Self::JsonNumber {
                text,
                target,
                cause,
            } => format!(
                "JSON number {text:?} cannot decode as {}: {}",
                <&str>::from(*target),
                match cause {
                    JsonNumberFault::NotIntegerRepresentation =>
                        "not an accepted integer representation",
                    JsonNumberFault::OutOfRange => "out of range",
                    JsonNumberFault::NonFinite => "not finite",
                }
            ),
            Self::JsonMapKey {
                text,
                lexeme,
                target,
            } => format!(
                "JSON map key {text:?} (token {lexeme:?}) cannot decode as {}: expected an unescaped numeric spelling valid for this type",
                <&str>::from(*target)
            ),
            Self::JsonString(JsonStringFailure::BorrowedRequired) => {
                "JSON string requires borrowing but contains escapes".into()
            }
            Self::JsonSyntax(c) => c.describe(),
            Self::Base64(c) => c.describe(),
            Self::FiniteBits(bits) => format!("IEEE bits {bits} do not represent a finite float"),
            Self::OsStringPlatform { expected, found } => format!(
                "cannot decode a {} OS string on {}",
                found.describe(),
                expected.describe()
            ),
            Self::Path { shown, cause } => format!("path {shown}: {}", cause.describe()),
            Self::Trace(c) => c.describe(),
            Self::ReservedEnvironment { name, reserved } => format!(
                "environment variable {name:?} is reserved ({})",
                <&str>::from(*reserved)
            ),
            Self::DurationOverflow { seconds, nanos } => {
                format!("duration overflows: {seconds} seconds and {nanos} nanoseconds")
            }
            Self::CaptureOverrun { kept, total } => format!(
                "a capture keeps {} of its stream, which wrote only {total}: a kept prefix is never longer than the total",
                crate::text::plural(kept.to_u64(), "byte"),
            ),
            Self::CeilingOverrun {
                ceiling_len,
                grants,
            } => format!(
                "ceiling length {ceiling_len} exceeds the grant stack's {}",
                crate::text::plural(grants.to_u64(), "layer"),
            ),
            Self::UnresolvedRow { row, defect } => {
                let head = format!("names row {row}");
                match defect {
                    RowDefect::Forward(before) => format!(
                        "{head}, but rows are read in order and only the {} before it can be named; that row comes later",
                        crate::text::plural(before.to_u64(), "row")
                    ),
                    RowDefect::Absent(rows) => format!(
                        "{head}, but the image holds only {}",
                        crate::text::plural(rows.to_u64(), "row")
                    ),
                    RowDefect::Kind { expected, found } => format!(
                        "{head}, expecting {}, but it holds {}",
                        expected.describe(),
                        found.describe()
                    ),
                }
            }
            Self::UnknownBuiltin(name) => {
                format!("the receiving runtime has no builtin `{name}`; a builtin crosses by name")
            }
            Self::SaturatedBuiltin {
                name,
                arity,
                supplied,
            } => {
                if supplied.to_u64() == 0 {
                    format!(
                        "partial builtin `{name}` supplies 0 of its {}; a bare builtin carries no supplied row",
                        crate::text::plural(arity.to_u64(), "argument")
                    )
                } else {
                    format!(
                        "partial builtin `{name}` supplies {supplied} of its {}; a partial builtin awaits at least one argument",
                        crate::text::plural(arity.to_u64(), "argument")
                    )
                }
            }
            Self::TooDeep(limit) => format!(
                "the document nests more than {} deep",
                crate::text::plural(limit.to_u64(), "level")
            ),
            Self::UnorderedField(key) => format!(
                "field {key:?} sorts before the field above it; the fields of a record or map are sorted by key"
            ),
            Self::RecIndex { index, members } => format!(
                "names member {index} of a recursive group that has {}",
                crate::text::plural(members.to_u64(), "member")
            ),
            Self::DanglingNode { sort, id, nodes } => {
                let sort = sort.noun();
                format!(
                    "names {sort} node {id}, but the type has only {}",
                    crate::text::plural(nodes.to_u64(), &format!("{sort} node"))
                )
            }
            Self::UnguardedCycle { sort, id } => format!(
                "{} node {id} lies on a cycle that passes through no list, map, record or variant; a type recurs only through data",
                sort.noun()
            ),
            Self::VariableConflict { sort, var } => match sort {
                VarSort::Value => {
                    format!("writes value variable {var} at two nodes; a variable is one node")
                }
                VarSort::Computation => {
                    format!(
                        "writes computation variable {var} at two nodes; a variable is one node"
                    )
                }
                VarSort::Row => format!(
                    "writes row variable {var} with two depths or weaknesses; every tail it ends agrees on both"
                ),
            },
            Self::SchemeNames { bound, schemed } => {
                let list = |names: &[String]| {
                    if names.is_empty() {
                        "nothing".to_owned()
                    } else {
                        names
                            .iter()
                            .map(|name| format!("`{name}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                };
                format!(
                    "a definition's pattern binds {} but its schemes name {}; it carries exactly one scheme per bound name",
                    list(bound),
                    list(schemed)
                )
            }
            Self::Host(host) => host.message().to_owned(),
        }
    }
}

impl Base64Failure {
    #[must_use]
    fn describe(&self) -> String {
        match self {
            Self::InvalidByte { index, byte } => {
                format!("invalid base64 byte {byte} at index {index}")
            }
            Self::InvalidLength(length) => format!("invalid base64 length {length}"),
            Self::InvalidLastSymbol { index, byte } => {
                format!("invalid final base64 symbol {byte} at index {index}")
            }
            Self::InvalidPadding => "invalid base64 padding".into(),
        }
    }
}

impl LexicalPathFailure {
    #[must_use]
    fn describe(&self) -> &'static str {
        match self {
            Self::Relative => "path must be absolute",
            Self::MalformedRoot => "malformed path root",
            Self::MoreThanRoot => "expected only a path root",
            Self::EntryName(c) => c.describe(),
            Self::ParentInPosition => "parent component is not a canonical position",
            Self::NonCanonicalPosition => "path position is not canonical",
            Self::NotWorkingDirectory(rules) => match rules {
                PathRules::Posix => "working-directory path must be absolute",
                PathRules::Windows => "working-directory path must be absolute on a drive or share",
            },
        }
    }
}

impl TraceDecodeFailure {
    #[must_use]
    fn describe(&self) -> String {
        match self {
            Self::NonDirectorySpine => "path trace spine contains a non-directory".into(),
            Self::PositionMismatch { assembled, claimed } => {
                format!("path trace assembles {assembled:?}, but claims {claimed:?}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonInputFailure {
    Syntax(JsonSyntaxFailure),
    Decode(DecodeFailure),
}
variant!(JsonInputFailure {
    Syntax(JsonSyntaxFailure): "syntax",
    Decode(DecodeFailure): "decode",
});

impl JsonInputFailure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Syntax(c) => c.describe(),
            Self::Decode(c) => c.describe(),
        }
    }
}

impl fmt::Display for JsonInputFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}
impl std::error::Error for JsonInputFailure {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonEncodeCause {
    /// Escaped native spelling, including quotes.
    NonUnicodePath(String),
}
variant!(JsonEncodeCause {
    NonUnicodePath(String): "non-unicode-path",
});

impl JsonEncodeCause {
    #[must_use]
    fn describe(&self) -> String {
        match self {
            Self::NonUnicodePath(shown) => {
                format!("path {shown} is not Unicode and cannot be encoded as JSON")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonEncodeFailure {
    pub path: Vec<DataStep>,
    pub cause: JsonEncodeCause,
}
record!(JsonEncodeFailure {
    path: "path",
    cause: "cause"
});

impl JsonEncodeFailure {
    #[must_use]
    pub fn new(cause: JsonEncodeCause) -> Self {
        Self {
            path: Vec::new(),
            cause,
        }
    }

    #[must_use]
    pub fn at(mut self, step: DataStep) -> Self {
        self.path.insert(0, step);
        self
    }

    #[must_use]
    pub fn field(self, key: impl Into<String>) -> Self {
        self.at(DataStep::Field(key.into()))
    }

    #[must_use]
    pub fn index(self, index: Count) -> Self {
        self.at(DataStep::Index(index))
    }

    #[must_use]
    pub fn payload(self, tag: impl Into<String>) -> Self {
        self.at(DataStep::Payload(tag.into()))
    }

    #[must_use]
    pub(super) fn describe(&self) -> String {
        format!("{self}")
    }
}

impl fmt::Display for JsonEncodeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_path(&self.path, f)?;
        f.write_str(&self.cause.describe())
    }
}
impl std::error::Error for JsonEncodeFailure {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::FOValue;
    use crate::data::datum::{Datum, tag};

    fn check_projection(cause: &DecodeCause, expected: &FOValue, description: &str) {
        assert_eq!(&cause.clone().encode(), expected);
        assert_eq!(DecodeCause::decode(expected), Ok(cause.clone()));
        assert_eq!(cause.describe(), description);
    }

    #[test]
    fn unresolved_row_projects_reference_and_defect() {
        let row = || Count::from_u64(u64::MAX);
        let encoded = |defect: FOValue| {
            tag(
                "unresolved-row",
                Some(FOValue::Map {
                    entries: vec![("defect".into(), defect), ("row".into(), row().encode())].into(),
                }),
            )
        };
        let cases = [
            (
                RowDefect::Forward(Count::from_u64(3)),
                encoded(tag("forward", Some(Count::from_u64(3).encode()))),
                "names row 18446744073709551615, but rows are read in order and only the 3 rows before it can be named; that row comes later",
            ),
            (
                RowDefect::Absent(Count::from_u64(1)),
                encoded(tag("absent", Some(Count::from_u64(1).encode()))),
                "names row 18446744073709551615, but the image holds only 1 row",
            ),
            (
                RowDefect::Kind {
                    expected: RowKind::Env,
                    found: RowKind::List,
                },
                encoded(tag(
                    "kind",
                    Some(FOValue::Map {
                        entries: vec![
                            ("expected".into(), tag("env", None)),
                            ("found".into(), tag("list", None)),
                        ]
                        .into(),
                    }),
                )),
                "names row 18446744073709551615, expecting an environment row, but it holds a list row",
            ),
            (
                RowDefect::Kind {
                    expected: RowKind::List,
                    found: RowKind::Map,
                },
                encoded(tag(
                    "kind",
                    Some(FOValue::Map {
                        entries: vec![
                            ("expected".into(), tag("list", None)),
                            ("found".into(), tag("map", None)),
                        ]
                        .into(),
                    }),
                )),
                "names row 18446744073709551615, expecting a list row, but it holds a map row",
            ),
        ];
        for (defect, expected, description) in cases {
            check_projection(
                &DecodeCause::UnresolvedRow { row: row(), defect },
                &expected,
                description,
            );
        }
    }

    #[test]
    fn unknown_builtin_projects_its_name() {
        check_projection(
            &DecodeCause::UnknownBuiltin("has".into()),
            &tag(
                "unknown-builtin",
                Some(FOValue::String {
                    value: "has".into(),
                }),
            ),
            "the receiving runtime has no builtin `has`; a builtin crosses by name",
        );
    }

    #[test]
    fn saturated_builtin_projects_name_arity_and_supplied_count() {
        for (supplied, description) in [
            (
                0u64,
                "partial builtin `has` supplies 0 of its 2 arguments; a bare builtin carries no supplied row",
            ),
            (
                2,
                "partial builtin `has` supplies 2 of its 2 arguments; a partial builtin awaits at least one argument",
            ),
            (
                3,
                "partial builtin `has` supplies 3 of its 2 arguments; a partial builtin awaits at least one argument",
            ),
        ] {
            let expected = tag(
                "saturated-builtin",
                Some(FOValue::Map {
                    entries: vec![
                        ("arity".into(), Count::from_u64(2).encode()),
                        (
                            "name".into(),
                            FOValue::String {
                                value: "has".into(),
                            },
                        ),
                        ("supplied".into(), Count::from_u64(supplied).encode()),
                    ]
                    .into(),
                }),
            );
            check_projection(
                &DecodeCause::SaturatedBuiltin {
                    name: "has".into(),
                    arity: Count::from_u64(2),
                    supplied: Count::from_u64(supplied),
                },
                &expected,
                description,
            );
        }
    }

    #[test]
    fn marshalled_invariant_causes_describe_what_they_refuse() {
        let count = Count::from_u64;
        for (cause, description) in [
            (
                DecodeCause::TooDeep(count(1)),
                "the document nests more than 1 level deep",
            ),
            (
                DecodeCause::CeilingOverrun {
                    ceiling_len: count(3),
                    grants: count(1),
                },
                "ceiling length 3 exceeds the grant stack's 1 layer",
            ),
            (
                DecodeCause::UnorderedField("a".into()),
                "field \"a\" sorts before the field above it; the fields of a record or map are sorted by key",
            ),
            (
                DecodeCause::RecIndex {
                    index: count(2),
                    members: count(2),
                },
                "names member 2 of a recursive group that has 2 members",
            ),
            (
                DecodeCause::DanglingNode {
                    sort: NodeSort::Computation,
                    id: count(5),
                    nodes: count(1),
                },
                "names computation node 5, but the type has only 1 computation node",
            ),
            (
                DecodeCause::UnguardedCycle {
                    sort: NodeSort::Value,
                    id: count(2),
                },
                "value node 2 lies on a cycle that passes through no list, map, record or variant; a type recurs only through data",
            ),
            (
                DecodeCause::VariableConflict {
                    sort: VarSort::Row,
                    var: count(3),
                },
                "writes row variable 3 with two depths or weaknesses; every tail it ends agrees on both",
            ),
            (
                DecodeCause::VariableConflict {
                    sort: VarSort::Value,
                    var: count(4),
                },
                "writes value variable 4 at two nodes; a variable is one node",
            ),
            (
                DecodeCause::SchemeNames {
                    bound: vec!["x".into(), "y".into()],
                    schemed: vec![],
                },
                "a definition's pattern binds `x`, `y` but its schemes name nothing; it carries exactly one scheme per bound name",
            ),
        ] {
            assert_eq!(
                DecodeCause::decode(&cause.clone().encode()),
                Ok(cause.clone())
            );
            assert_eq!(cause.describe(), description);
        }
    }

    #[test]
    fn decode_and_encode_paths_prepend_outer_context() {
        let path = vec![
            DataStep::Field("outer".into()),
            DataStep::Index(Count::from_u64(3)),
            DataStep::Payload("inner".into()),
        ];
        let decode = DecodeFailure::new(DecodeCause::host(&crate::fact::TestCause::Plain(
            "bad".into(),
        )))
        .payload("inner")
        .index(Count::from_u64(3))
        .field("outer");
        let encode = JsonEncodeFailure::new(JsonEncodeCause::NonUnicodePath("\"path\"".into()))
            .payload("inner")
            .index(Count::from_u64(3))
            .field("outer");
        assert_eq!(decode.path, path);
        assert_eq!(encode.path, path);
        assert_eq!(DecodeFailure::decode(&decode.clone().encode()), Ok(decode));
        assert_eq!(
            JsonEncodeFailure::decode(&encode.clone().encode()),
            Ok(encode)
        );
    }

    #[test]
    fn boxed_decode_cause_preserves_datum_and_json_equality() {
        let cause = DecodeCause::MissingField("required".into());
        let failure = DecodeFailure::new(cause.clone())
            .payload("inner")
            .index(u64::MAX.into())
            .field("outer");
        let expected = crate::data::FOValue::Map {
            entries: vec![
                ("cause".into(), cause.encode()),
                ("path".into(), failure.path.clone().encode()),
            ]
            .into(),
        };
        assert_eq!(failure.clone().encode(), expected);
        assert_eq!(DecodeFailure::decode(&expected), Ok(failure.clone()));
        let bytes = crate::data::json::to_datum_vec(&failure);
        assert_eq!(
            crate::data::json::from_datum_slice::<DecodeFailure>(&bytes),
            Ok(failure)
        );
    }

    #[test]
    fn malformed_decode_failure_is_an_ordinary_failure() {
        let malformed = crate::data::datum::tag("shape", None);
        let failure = DecodeCause::decode(&malformed).unwrap_err();
        assert_eq!(failure.path, vec![DataStep::Payload("shape".into())]);
        assert!(matches!(*failure.cause, DecodeCause::Shape(_)));
    }

    #[test]
    fn json_domain_facts_retain_lossless_operands() {
        let causes = [
            DecodeCause::FiniteBits(Count::from_u64(u64::MAX)),
            DecodeCause::JsonNumber {
                text: "340282366920938463463374607431768211456".into(),
                target: JsonNumberTarget::U128,
                cause: JsonNumberFault::OutOfRange,
            },
            DecodeCause::DurationOverflow {
                seconds: Count::from_u64(u64::MAX),
                nanos: u32::MAX,
            },
            DecodeCause::Base64(Base64Failure::InvalidByte {
                index: Count::from_u64(1_u64 << 63),
                byte: 255,
            }),
        ];
        for cause in causes {
            assert_eq!(DecodeCause::decode(&cause.clone().encode()), Ok(cause));
        }
    }
}
