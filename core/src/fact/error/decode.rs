//! Structured decoding and JSON encoding failures.

use super::host::{HostCause, HostFailure};
use super::shared::{
    ActualValue, Count, CountRule, EntryNameFailure, Expected, JsonSyntaxFailure, Located,
    RegexFailure, quoted,
};
use crate::data::datum::Datum;
use crate::environ::Reserved;
use crate::fact::{Decision, Resource};
use crate::path::PathRules;
use crate::text::{near_names, plural};
use strum::IntoStaticStr;
use thiserror::Error;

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

    /// This refusal of a tag, where `tag` too would have done.
    #[must_use]
    pub(crate) fn or_tag(mut self, tag: &str) -> Self {
        if self.path.is_empty()
            && let DecodeCause::UnknownTag { offered: tags, .. }
            | DecodeCause::Shape {
                expected: Expected::Tags(tags),
                ..
            } = &mut *self.cause
        {
            tags.push(tag.into());
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum DecodeIntegerTarget {
    #[error("a byte (0..=255)")]
    Byte,
    #[error("a failure status (1..=255; 0 is success)")]
    FailureStatus,
    #[error("an i32 (-2147483648..=2147483647)")]
    I32,
    #[error("a u16 (0..=65535)")]
    U16,
    #[error("a u32 (0..=4294967295)")]
    U32,
    #[error("a non-negative integer")]
    U64,
    #[error("a non-negative integer this host can index")]
    Usize,
    #[error("a descriptor ral hands to a child (98..=2147483647)")]
    HandoffFd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonShape {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum JsonNumberFault {
    #[error("not an accepted integer representation")]
    NotIntegerRepresentation,
    #[error("out of range")]
    OutOfRange,
    #[error("not finite")]
    NonFinite,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[allow(
    clippy::enum_variant_names,
    reason = "names mirror base64::DecodeError variants and their encoded labels"
)]
pub enum Base64Failure {
    #[error("invalid base64 byte {byte} at index {index}")]
    InvalidByte { index: Count, byte: u8 },
    #[error("invalid base64 length {0}")]
    InvalidLength(Count),
    #[error("invalid final base64 symbol {byte} at index {index}")]
    InvalidLastSymbol { index: Count, byte: u8 },
    #[error("invalid base64 padding")]
    InvalidPadding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum OsStringPlatform {
    #[error("Unix")]
    Unix,
    #[error("Windows")]
    Windows,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum LexicalPathFailure {
    #[error("path must be absolute")]
    Relative,
    #[error("malformed path root")]
    MalformedRoot,
    #[error("expected only a path root")]
    MoreThanRoot,
    #[error("{0}")]
    EntryName(EntryNameFailure),
    #[error("parent component is not a canonical position")]
    ParentInPosition,
    #[error("path position is not canonical")]
    NonCanonicalPosition,
    #[error(
        "working-directory path must be absolute{}",
        match .0 { PathRules::Posix => "", PathRules::Windows => " on a drive or share" }
    )]
    NotWorkingDirectory(PathRules),
}

/// Which kind of row a marshalled image holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum RowKind {
    #[error("an environment row")]
    Env,
    #[error("a list row")]
    List,
    #[error("a map row")]
    Map,
}

/// Why a named row cannot be used where it is named.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RowDefect {
    /// A later row; the count is the number of rows in scope.
    #[error("but rows are read in order and only the {} before it can be named; that row comes later", plural(.0.to_u64(), "row"))]
    Forward(Count),
    /// A row outside the image; the count is the image length.
    #[error("but the image holds only {}", plural(.0.to_u64(), "row"))]
    Absent(Count),
    /// A row of the wrong kind.
    #[error("expecting {expected}, but it holds {found}")]
    Kind { expected: RowKind, found: RowKind },
}

/// Which of a type graph's two node arrays an index names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum NodeSort {
    Value,
    Computation,
}

/// The sort of a type variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum VarSort {
    Value,
    Computation,
    Row,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum DecodeCause {
    #[error("expected {expected}, got {found}")]
    Shape {
        expected: Expected,
        found: ActualValue,
    },
    #[error("missing required field {0:?}")]
    MissingField(String),
    #[error("unknown field {field:?}{}", offering(.field, .offered))]
    UnknownField { field: String, offered: Vec<String> },
    #[error("field {0:?} given twice")]
    DuplicateField(String),
    #[error("unknown tag {tag:?}{}", offering(.tag, .offered))]
    UnknownTag { tag: String, offered: Vec<String> },
    #[error("tag {0:?} requires a value")]
    MissingPayload(String),
    #[error("tag {tag:?} takes no value; got {found}")]
    UnexpectedPayload { tag: String, found: ActualValue },
    #[error("{value} is not {target}")]
    IntegerRange {
        value: i64,
        target: DecodeIntegerTarget,
    },
    #[error("{0} exceeds the host's index range")]
    UsizeRange(Count),
    #[error("expected a length of {expected}, got {got}")]
    Length { expected: CountRule, got: Count },
    #[error("a `{resource}` check is never `{decision}`")]
    CheckDecision {
        resource: Resource,
        decision: Decision,
    },
    #[error("{0}")]
    Regex(RegexFailure),
    #[error("expected JSON {}, got {found}", either(.expected))]
    JsonShape {
        expected: Vec<JsonShape>,
        found: JsonShape,
    },
    #[error("JSON number {text:?} cannot decode as {target}: {cause}")]
    JsonNumber {
        text: String,
        target: JsonNumberTarget,
        cause: JsonNumberFault,
    },
    #[error(
        "JSON map key {text:?} (token {lexeme:?}) cannot decode as {target}: expected an unescaped numeric spelling valid for this type"
    )]
    JsonMapKey {
        text: String,
        lexeme: String,
        target: JsonNumberTarget,
    },
    #[error("{0}")]
    JsonSyntax(JsonSyntaxFailure),
    #[error("{0}")]
    Base64(Base64Failure),
    #[error("IEEE bits {0} do not represent a finite float")]
    FiniteBits(Count),
    #[error("cannot decode a {found} OS string on {expected}")]
    OsStringPlatform {
        expected: OsStringPlatform,
        found: OsStringPlatform,
    },
    #[error("path {shown}: {cause}")]
    Path {
        /// Escaped native spelling, including quotes.
        shown: String,
        cause: LexicalPathFailure,
    },
    /// Escaped native spelling, including quotes.
    #[error("path {0} is not UTF-8")]
    NonUtf8Path(String),
    #[error("path trace spine contains a non-directory")]
    NonDirectorySpine,
    #[error("environment variable {name:?} is reserved ({})", <&str>::from(*.reserved))]
    ReservedEnvironment { name: String, reserved: Reserved },
    #[error("environment variable name {0:?} is empty or holds `=` or NUL")]
    EnvironmentName(String),
    #[error("the value of environment variable {0:?} holds NUL")]
    EnvironmentValue(String),
    #[error("duration overflows: {seconds} seconds and {nanos} nanoseconds")]
    DurationOverflow { seconds: Count, nanos: u32 },
    /// A captured stream keeping more bytes than it claims were written.
    #[error("a capture keeps {} of its stream, which wrote only {total}: a kept prefix is never longer than the total", plural(.kept.to_u64(), "byte"))]
    CaptureOverrun { kept: Count, total: Count },
    /// A session's launch-ceiling grant offset exceeds its grant stack length.
    #[error("ceiling length {ceiling_len} exceeds the grant stack's {}", plural(.grants.to_u64(), "layer"))]
    CeilingOverrun { ceiling_len: Count, grants: Count },
    #[error("names row {row}, {defect}")]
    UnresolvedRow { row: Count, defect: RowDefect },
    #[error("the receiving runtime has no builtin `{0}`; a builtin crosses by name")]
    UnknownBuiltin(String),
    /// A JSON document nests deeper than this many levels.
    #[error("the document nests more than {} deep", plural(.0.to_u64(), "level"))]
    TooDeep(Count),
    /// A token that no first-order value has at this place, or one missing.
    #[error("no value has this token here, or its tokens end before it does")]
    Token,
    /// A field that sorts before its predecessor.
    #[error(
        "field {0:?} sorts before the field above it; the fields of a record or map are sorted by key"
    )]
    UnorderedField(String),
    /// A recursive group's member index beyond the group.
    #[error("names member {index} of a recursive group that has {}", plural(.members.to_u64(), "member"))]
    RecIndex { index: Count, members: Count },
    /// A type graph's node index beyond its nodes of that sort.
    #[error("names {sort} node {id}, but the type has only {}", plural(.nodes.to_u64(), &format!("{sort} node")))]
    DanglingNode {
        sort: NodeSort,
        id: Count,
        nodes: Count,
    },
    /// A node on a type cycle that passes through no list, map, record or variant.
    #[error(
        "{sort} node {id} lies on a cycle that passes through no list, map, record or variant; a type recurs only through data"
    )]
    UnguardedCycle { sort: NodeSort, id: Count },
    /// A type variable a graph describes twice.
    #[error("writes {sort} variable {var} {}", conflict(*.sort))]
    VariableConflict { sort: VarSort, var: Count },
    /// A definition whose schemes and pattern bind different names.
    #[error(
        "a definition's pattern binds {} but its schemes name {}; it carries exactly one scheme per bound name",
        backticked(.bound), backticked(.schemed)
    )]
    SchemeNames {
        bound: Vec<String>,
        schemed: Vec<String>,
    },
    /// A type's own reader refused, in its words.
    #[error("{0}")]
    Refused(String),
    #[error("{}", .0.message())]
    Host(Box<HostFailure>),
}

impl DecodeCause {
    pub fn host<C: HostCause>(cause: &C) -> Self {
        Self::Host(Box::new(HostFailure::of(cause)))
    }
}

fn either(shapes: &[JsonShape]) -> String {
    let shapes: Vec<_> = shapes.iter().map(ToString::to_string).collect();
    shapes.join(" or ")
}

fn conflict(sort: VarSort) -> &'static str {
    match sort {
        VarSort::Value | VarSort::Computation => "at two nodes; a variable is one node",
        VarSort::Row => "with two depths or weaknesses; every tail it ends agrees on both",
    }
}

fn backticked(names: &[String]) -> String {
    if names.is_empty() {
        return "nothing".into();
    }
    let names: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
    names.join(", ")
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
        quoted(offered),
        suggestion.map_or_else(String::new, |near| format!(" (did you mean {near:?}?)"))
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum JsonInputFailure {
    #[error("{0}")]
    Syntax(JsonSyntaxFailure),
    #[error("{0}")]
    Decode(DecodeFailure),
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
        ] {
            assert_eq!(cause.to_string(), description);
        }
    }

    #[test]
    fn decode_paths_prepend_outer_context() {
        let path = crate::test_helper::steps("outer.3.`inner");
        let decode = DecodeFailure::new(DecodeCause::MissingField("x".into()));
        let decode = decode.payload("inner").index(3u64.into()).field("outer");
        assert_eq!(decode.path, path);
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
            assert_eq!(
                field.to_string(),
                format!("unknown field \"alow\"{listing}")
            );
            assert_eq!(tag.to_string(), format!("unknown tag \"alow\"{listing}"));
        }
    }
}
