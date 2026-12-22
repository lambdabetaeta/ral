//! Structured decoding and JSON encoding failures.

use super::host::{HostCause, HostFailure};
use super::shared::{
    Count, CountRule, EntryNameFailure, Expected, Found, JsonSyntaxFailure, Located, RegexFailure,
};
use crate::environ::Reserved;
use crate::fact::{Decision, Resource};
use crate::path::PathRules;
use crate::text::near_names;
use crate::{label, variant};
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

/// A decode cause and its path.
pub type DecodeFailure = Located<Box<DecodeCause>>;

impl DecodeFailure {
    #[must_use]
    pub fn new(cause: DecodeCause) -> Self {
        Self {
            path: Vec::new(),
            cause: Box::new(cause),
        }
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!("{self}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DecodeIntegerTarget {
    Byte,
    FailureStatus,
    I32,
    U16,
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
            Self::U16 => "a u16 (0..=65535)",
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
    /// A later row; the count is the number of rows in scope.
    Forward(Count),
    /// A row outside the image; the count is the image length.
    Absent(Count),
    /// A row of the wrong kind.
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
    Shape {
        expected: Expected,
        found: Found,
    },
    MissingField(String),
    UnknownField {
        field: String,
        offered: Vec<String>,
    },
    DuplicateField(String),
    DuplicateElement,
    UnknownTag {
        tag: String,
        offered: Vec<String>,
    },
    MissingPayload(String),
    UnexpectedPayload {
        tag: String,
        found: Found,
    },
    IntegerRange {
        value: i64,
        target: DecodeIntegerTarget,
    },
    UsizeRange(Count),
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
    /// Escaped native spelling, including quotes.
    NonUtf8Path(String),
    NonDirectorySpine,
    ReservedEnvironment {
        name: String,
        reserved: Reserved,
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
    /// A JSON document nests deeper than this many levels.
    TooDeep(Count),
    /// A field that sorts before its predecessor.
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
    Shape { expected: "expected", found: "found" }: "shape",
    MissingField(String): "missing-field",
    UnknownField { field: "field", offered: "offered" }: "unknown-field",
    DuplicateField(String): "duplicate-field",
    DuplicateElement: "duplicate-element",
    UnknownTag { tag: "tag", offered: "offered" }: "unknown-tag",
    MissingPayload(String): "missing-payload",
    UnexpectedPayload { tag: "tag", found: "found" }: "unexpected-payload",
    IntegerRange { value: "value", target: "target" }: "integer-range",
    UsizeRange(Count): "usize-range",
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
    NonUtf8Path(String): "non-utf8-path",
    NonDirectorySpine: "non-directory-spine",
    ReservedEnvironment { name: "name", reserved: "reserved" }: "reserved-environment",
    DurationOverflow { seconds: "seconds", nanos: "nanos" }: "duration-overflow",
    CaptureOverrun { kept: "kept", total: "total" }: "capture-overrun",
    CeilingOverrun { ceiling_len: "ceiling-len", grants: "grants" }: "ceiling-overrun",
    UnresolvedRow { row: "row", defect: "defect" }: "unresolved-row",
    UnknownBuiltin(String): "unknown-builtin",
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
            Self::Shape {
                expected: Expected::BlockNotBuiltin(name),
                ..
            } => format!(
                "expected a block, got the builtin `{name}`; wrap it as `{{ |args| {name} ...$args }}`"
            ),
            Self::Shape { expected, found } => {
                format!("expected {}, got {}", expected.describe(), found.describe())
            }
            Self::MissingField(field) => format!("missing required field {field:?}"),
            Self::UnknownField { field, offered } => {
                format!("unknown field {field:?}{}", offering(field, offered))
            }
            Self::DuplicateField(field) => format!("field {field:?} given twice"),
            Self::DuplicateElement => "element occurs more than once in the set".into(),
            Self::UnknownTag { tag, offered } => {
                format!("unknown tag {tag:?}{}", offering(tag, offered))
            }
            Self::MissingPayload(tag) => format!("tag {tag:?} requires a value"),
            Self::UnexpectedPayload { tag, found } => {
                format!("tag {tag:?} takes no value; got {}", found.describe())
            }
            Self::IntegerRange { value, target } => format!("{value} is not {}", target.describe()),
            Self::UsizeRange(value) => format!("{value} exceeds the host's index range"),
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
            Self::NonUtf8Path(shown) => format!("path {shown} is not UTF-8"),
            Self::NonDirectorySpine => "path trace spine contains a non-directory".into(),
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

/// List the offered names and suggest an unambiguous near match.
fn offering(name: &str, offered: &[String]) -> String {
    if offered.is_empty() {
        return String::new();
    }
    let distance = |other: &str| strsim::damerau_levenshtein(name, other);
    let suggestion = match near_names(name, offered.iter().map(String::as_str), 2).as_slice() {
        [nearest] => Some(*nearest),
        [nearest, next] if distance(nearest) < distance(next) => Some(*nearest),
        _ => None,
    };
    format!(
        "; expected {}{}",
        offered
            .iter()
            .map(|name| format!("{name:?}"))
            .collect::<Vec<_>>()
            .join(", "),
        suggestion.map_or_else(String::new, |near| format!(" (did you mean {near:?}?)"))
    )
}

impl fmt::Display for DecodeCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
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

pub type JsonEncodeFailure = Located<JsonEncodeCause>;

impl JsonEncodeFailure {
    #[must_use]
    pub fn new(cause: JsonEncodeCause) -> Self {
        Self {
            path: Vec::new(),
            cause,
        }
    }
}

impl fmt::Display for JsonEncodeCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_what_was_refused_and_what_would_do() {
        let count = Count::from_u64;
        let row = |defect| DecodeCause::UnresolvedRow {
            row: count(9),
            defect,
        };
        let conflict = |sort| DecodeCause::VariableConflict {
            sort,
            var: count(3),
        };
        for (cause, description) in [
            (
                row(RowDefect::Forward(count(3))),
                "names row 9, but rows are read in order and only the 3 rows before it can be named; that row comes later",
            ),
            (
                row(RowDefect::Absent(count(1))),
                "names row 9, but the image holds only 1 row",
            ),
            (
                row(RowDefect::Kind {
                    expected: RowKind::Env,
                    found: RowKind::List,
                }),
                "names row 9, expecting an environment row, but it holds a list row",
            ),
            (
                DecodeCause::UnknownBuiltin("has".into()),
                "the receiving runtime has no builtin `has`; a builtin crosses by name",
            ),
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
                DecodeCause::CaptureOverrun {
                    kept: count(2),
                    total: count(1),
                },
                "a capture keeps 2 bytes of its stream, which wrote only 1: a kept prefix is never longer than the total",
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
                conflict(VarSort::Row),
                "writes row variable 3 with two depths or weaknesses; every tail it ends agrees on both",
            ),
            (
                conflict(VarSort::Value),
                "writes value variable 3 at two nodes; a variable is one node",
            ),
            (
                DecodeCause::SchemeNames {
                    bound: vec!["x".into(), "y".into()],
                    schemed: vec![],
                },
                "a definition's pattern binds `x`, `y` but its schemes name nothing; it carries exactly one scheme per bound name",
            ),
            (
                DecodeCause::Shape {
                    expected: Expected::BlockNotBuiltin("length".into()),
                    found: Found::Block,
                },
                "expected a block, got the builtin `length`; wrap it as `{ |args| length ...$args }`",
            ),
        ] {
            assert_eq!(cause.describe(), description);
        }
    }

    #[test]
    fn decode_and_encode_paths_prepend_outer_context() {
        let path = crate::test_helper::steps("outer.3.`inner");
        let decode = DecodeFailure::new(DecodeCause::MissingField("x".into()));
        let decode = decode.payload("inner").index(3u64.into()).field("outer");
        assert_eq!(decode.path, path);
        let encode = JsonEncodeFailure::new(JsonEncodeCause::NonUnicodePath("\"path\"".into()));
        let encode = encode.payload("inner").index(3u64.into()).field("outer");
        assert_eq!(encode.path, path);
    }

    #[test]
    fn unknown_names_offer_every_name_and_a_unique_nearest_one() {
        for (offered, listing) in [
            (
                &["allow", "deny"][..],
                r#"; expected "allow", "deny" (did you mean "allow"?)"#,
            ),
            (&["allow", "slow"], r#"; expected "allow", "slow""#),
            (
                &["allow", "allows"],
                r#"; expected "allow", "allows" (did you mean "allow"?)"#,
            ),
            (
                &["allow", "allow"],
                r#"; expected "allow", "allow" (did you mean "allow"?)"#,
            ),
            (&["deny"], r#"; expected "deny""#),
            (&[], ""),
        ] {
            let offered: Vec<String> = offered.iter().copied().map(Into::into).collect();
            let field = DecodeCause::UnknownField {
                field: "alow".into(),
                offered: offered.clone(),
            };
            let tag = DecodeCause::UnknownTag {
                tag: "alow".into(),
                offered,
            };
            assert_eq!(field.describe(), format!("unknown field \"alow\"{listing}"));
            assert_eq!(tag.describe(), format!("unknown tag \"alow\"{listing}"));
        }
    }
}
