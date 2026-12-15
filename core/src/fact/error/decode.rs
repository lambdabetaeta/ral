//! Structured decoding and JSON encoding failures; no I/O or enclosing reasons.

use super::shared::{
    AgentNameFailure, Count, CountRule, CronFailure, DataStep, DurationFailure, EntryNameFailure,
    Found, InvertedTurnSpan, JsonSyntaxFailure, RegexFailure, ReservedVar, ShapeFailure,
    UnexpectedPayload, UnknownField, UnknownTag,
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
    pub fn describe(self) -> &'static str {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeIntegerRange {
    pub value: i64,
    pub target: DecodeIntegerTarget,
}
record!(DecodeIntegerRange {
    value: "value",
    target: "target"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeLength {
    pub expected: CountRule,
    pub got: Count,
}
record!(DecodeLength {
    expected: "expected",
    got: "got"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckDecisionFailure {
    pub resource: Resource,
    pub decision: Decision,
}
record!(CheckDecisionFailure {
    resource: "resource",
    decision: "decision"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardFailure {
    NotCard(Found),
    Empty,
}
variant!(CardFailure { NotCard(Found): "not-card", Empty: "empty" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteFailureTooLong {
    pub bytes: Count,
    pub limit: Count,
}
record!(NoteFailureTooLong {
    bytes: "bytes",
    limit: "limit"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteFailure {
    Empty,
    TooLong(NoteFailureTooLong),
    Multiline,
}
variant!(NoteFailure { Empty: "empty", TooLong(NoteFailureTooLong): "too-long", Multiline: "multiline" });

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonShapeFailure {
    pub expected: Vec<JsonShape>,
    pub found: JsonShape,
}
record!(JsonShapeFailure {
    expected: "expected",
    found: "found"
});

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonNumberFailure {
    pub text: String,
    pub target: JsonNumberTarget,
    pub cause: JsonNumberFault,
}
record!(JsonNumberFailure {
    text: "text",
    target: "target",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonMapKeyFailure {
    pub text: String,
    pub lexeme: String,
    pub target: JsonNumberTarget,
}
record!(JsonMapKeyFailure {
    text: "text",
    lexeme: "lexeme",
    target: "target"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonStringFailure {
    BorrowedRequired,
}
label!(JsonStringFailure);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base64FailureInvalidByte {
    pub index: Count,
    pub byte: u8,
}
record!(Base64FailureInvalidByte {
    index: "index",
    byte: "byte"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base64FailureInvalidLength {
    pub length: Count,
}
record!(Base64FailureInvalidLength { length: "length" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base64FailureInvalidLastSymbol {
    pub index: Count,
    pub byte: u8,
}
record!(Base64FailureInvalidLastSymbol {
    index: "index",
    byte: "byte"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Base64Failure {
    InvalidByte(Base64FailureInvalidByte),
    InvalidLength(Base64FailureInvalidLength),
    InvalidLastSymbol(Base64FailureInvalidLastSymbol),
    InvalidPadding,
}
variant!(Base64Failure {
    InvalidByte(Base64FailureInvalidByte): "invalid-byte", InvalidLength(Base64FailureInvalidLength): "invalid-length",
    InvalidLastSymbol(Base64FailureInvalidLastSymbol): "invalid-last-symbol", InvalidPadding: "invalid-padding",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiniteBitsFailure {
    pub bits: Count,
}
record!(FiniteBitsFailure { bits: "bits" });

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
pub struct OsStringPlatformFailure {
    pub expected: OsStringPlatform,
    pub found: OsStringPlatform,
}
record!(OsStringPlatformFailure {
    expected: "expected",
    found: "found"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexicalPathFailureNotWorkingDirectory {
    pub rules: PathRules,
}
record!(LexicalPathFailureNotWorkingDirectory { rules: "rules" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LexicalPathFailure {
    Relative,
    MalformedRoot,
    MoreThanRoot,
    EntryName(EntryNameFailure),
    ParentInPosition,
    NonCanonicalPosition,
    NotWorkingDirectory(LexicalPathFailureNotWorkingDirectory),
}
variant!(LexicalPathFailure {
    Relative: "relative", MalformedRoot: "malformed-root", MoreThanRoot: "more-than-root",
    EntryName(EntryNameFailure): "entry-name", ParentInPosition: "parent-in-position",
    NonCanonicalPosition: "non-canonical-position", NotWorkingDirectory(LexicalPathFailureNotWorkingDirectory): "not-working-directory",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathDecodeFailure {
    /// Escaped native spelling, including quotes.
    pub shown: String,
    pub cause: LexicalPathFailure,
}
record!(PathDecodeFailure {
    shown: "shown",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceDecodeFailurePositionMismatch {
    pub assembled: String,
    pub claimed: String,
}
record!(TraceDecodeFailurePositionMismatch {
    assembled: "assembled",
    claimed: "claimed"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceDecodeFailure {
    NonDirectorySpine,
    PositionMismatch(TraceDecodeFailurePositionMismatch),
}
variant!(TraceDecodeFailure {
    NonDirectorySpine: "non-directory-spine", PositionMismatch(TraceDecodeFailurePositionMismatch): "position-mismatch",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealSpellingFailure {
    pub text: String,
}
record!(SealSpellingFailure { text: "text" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedEnvironmentFailure {
    pub name: String,
    pub reserved: ReservedVar,
}
record!(ReservedEnvironmentFailure {
    name: "name",
    reserved: "reserved"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViaFailureDuplicateTag {
    pub tag: String,
}
record!(ViaFailureDuplicateTag { tag: "tag" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViaFailure {
    Empty,
    EmptyTag,
    DuplicateTag(ViaFailureDuplicateTag),
}
variant!(ViaFailure { Empty: "empty", EmptyTag: "empty-tag", DuplicateTag(ViaFailureDuplicateTag): "duplicate-tag" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationOverflow {
    pub seconds: Count,
    pub nanos: u32,
}
record!(DurationOverflow {
    seconds: "seconds",
    nanos: "nanos"
});

/// A captured stream keeping more bytes than it claims were written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOverrun {
    pub kept: Count,
    pub total: Count,
}
record!(CaptureOverrun {
    kept: "kept",
    total: "total"
});

/// Why a named row cannot be used where it is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowDefect {
    /// Rows are read in order; this one is written after the naming row.
    /// Holds the count of rows written before the naming row.
    Forward(Count),
    /// The image holds this many rows, none of them the one named.
    Absent(Count),
}
variant!(RowDefect { Forward(Count): "forward", Absent(Count): "absent" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedRow {
    pub row: Count,
    pub defect: RowDefect,
}
record!(UnresolvedRow {
    row: "row",
    defect: "defect"
});

/// Why a builtin residual cannot be rebuilt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResidualDefect {
    /// A residual awaits at least one argument; this one supplied them all.
    Saturated,
    /// Holds the number of bindings its environment has.
    EnvironmentSize(Count),
    /// Its environment does not bind the builtin.
    BuiltinUnbound,
    /// Its environment binds something other than the receiver's builtin.
    BuiltinForeign,
    /// Its environment does not bind this supplied argument.
    ArgumentUnbound(String),
}
variant!(ResidualDefect { Saturated: "saturated", EnvironmentSize(Count): "environment-size", BuiltinUnbound: "builtin-unbound", BuiltinForeign: "builtin-foreign", ArgumentUnbound(String): "argument-unbound" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidResidual {
    pub name: String,
    pub arity: Count,
    pub supplied: Count,
    pub defect: ResidualDefect,
}
record!(InvalidResidual {
    name: "name",
    arity: "arity",
    supplied: "supplied",
    defect: "defect"
});

/// A recursive group's member index beyond the group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecIndex {
    pub index: Count,
    pub members: Count,
}
record!(RecIndex {
    index: "index",
    members: "members"
});

/// Which of a type graph's two node arrays an index names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum NodeSort {
    Value,
    Computation,
}
label!(NodeSort);

/// A type graph's node index beyond its nodes of that sort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingNode {
    pub sort: NodeSort,
    pub id: Count,
    pub nodes: Count,
}
record!(DanglingNode {
    sort: "sort",
    id: "id",
    nodes: "nodes"
});

/// A node on a type cycle that passes through no list, map, record or variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnguardedCycle {
    pub sort: NodeSort,
    pub id: Count,
}
record!(UnguardedCycle {
    sort: "sort",
    id: "id"
});

/// The sort of a type variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum VarSort {
    Value,
    Computation,
    Row,
}
label!(VarSort);

/// A type variable a graph describes twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableConflict {
    pub sort: VarSort,
    pub var: Count,
}
record!(VariableConflict {
    sort: "sort",
    var: "var"
});

/// A definition whose schemes and pattern bind different names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemeNames {
    pub bound: Vec<String>,
    pub schemed: Vec<String>,
}
record!(SchemeNames {
    bound: "bound",
    schemed: "schemed"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimestampParseFailure {
    pub text: String,
    pub detail: String,
}
record!(TimestampParseFailure {
    text: "text",
    detail: "detail"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeCause {
    Shape(ShapeFailure),
    MissingField(String),
    UnknownField(UnknownField),
    DuplicateField(String),
    UnknownTag(UnknownTag),
    MissingPayload(String),
    UnexpectedPayload(UnexpectedPayload),
    IntegerRange(DecodeIntegerRange),
    Length(DecodeLength),
    CheckDecision(CheckDecisionFailure),
    AgentName(AgentNameFailure),
    Cron(CronFailure),
    Duration(DurationFailure),
    TurnSpan(InvertedTurnSpan),
    Regex(RegexFailure),
    EmptyProviderRole,
    Card(CardFailure),
    Note(NoteFailure),
    JsonShape(JsonShapeFailure),
    JsonNumber(JsonNumberFailure),
    JsonMapKey(JsonMapKeyFailure),
    JsonString(JsonStringFailure),
    JsonSyntax(JsonSyntaxFailure),
    Base64(Base64Failure),
    FiniteBits(FiniteBitsFailure),
    OsStringPlatform(OsStringPlatformFailure),
    Path(PathDecodeFailure),
    Trace(TraceDecodeFailure),
    SealSpelling(SealSpellingFailure),
    ReservedEnvironment(ReservedEnvironmentFailure),
    Via(ViaFailure),
    DurationOverflow(DurationOverflow),
    CaptureOverrun(CaptureOverrun),
    Timestamp(TimestampParseFailure),
    UnresolvedRow(UnresolvedRow),
    UnknownBuiltin(String),
    InvalidResidual(InvalidResidual),
    OpenClosure(String),
    /// A JSON document nests deeper than this many levels.
    TooDeep(Count),
    /// A field that sorts before the one preceding it.
    UnorderedField(String),
    RecIndex(RecIndex),
    DanglingNode(DanglingNode),
    UnguardedCycle(UnguardedCycle),
    VariableConflict(VariableConflict),
    SchemeNames(SchemeNames),
}
variant!(DecodeCause {
    Shape(ShapeFailure): "shape", MissingField(String): "missing-field", UnknownField(UnknownField): "unknown-field",
    DuplicateField(String): "duplicate-field", UnknownTag(UnknownTag): "unknown-tag", MissingPayload(String): "missing-payload",
    UnexpectedPayload(UnexpectedPayload): "unexpected-payload", IntegerRange(DecodeIntegerRange): "integer-range",
    Length(DecodeLength): "length", CheckDecision(CheckDecisionFailure): "check-decision",
    AgentName(AgentNameFailure): "agent-name", Cron(CronFailure): "cron", Duration(DurationFailure): "duration",
    TurnSpan(InvertedTurnSpan): "turn-span", Regex(RegexFailure): "regex", EmptyProviderRole: "empty-provider-role",
    Card(CardFailure): "card", Note(NoteFailure): "note", JsonShape(JsonShapeFailure): "json-shape",
    JsonNumber(JsonNumberFailure): "json-number", JsonMapKey(JsonMapKeyFailure): "json-map-key",
    JsonString(JsonStringFailure): "json-string", JsonSyntax(JsonSyntaxFailure): "json-syntax",
    Base64(Base64Failure): "base64", FiniteBits(FiniteBitsFailure): "finite-bits",
    OsStringPlatform(OsStringPlatformFailure): "os-string-platform", Path(PathDecodeFailure): "path",
    Trace(TraceDecodeFailure): "trace", SealSpelling(SealSpellingFailure): "seal-spelling",
    ReservedEnvironment(ReservedEnvironmentFailure): "reserved-environment", Via(ViaFailure): "via",
    DurationOverflow(DurationOverflow): "duration-overflow", CaptureOverrun(CaptureOverrun): "capture-overrun",
    Timestamp(TimestampParseFailure): "timestamp",
    UnresolvedRow(UnresolvedRow): "unresolved-row", UnknownBuiltin(String): "unknown-builtin",
    InvalidResidual(InvalidResidual): "invalid-residual", OpenClosure(String): "open-closure",
    TooDeep(Count): "too-deep", UnorderedField(String): "unordered-field", RecIndex(RecIndex): "rec-index",
    DanglingNode(DanglingNode): "dangling-node", UnguardedCycle(UnguardedCycle): "unguarded-cycle",
    VariableConflict(VariableConflict): "variable-conflict",
    SchemeNames(SchemeNames): "scheme-names",
});

impl DecodeCause {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Shape(s) => format!(
                "expected {}, got {}",
                s.expected.describe(),
                s.found.describe()
            ),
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
            Self::IntegerRange(r) => format!("{} is not {}", r.value, r.target.describe()),
            Self::Length(l) => format!("expected a length of {}, got {}", l.expected, l.got),
            Self::CheckDecision(c) => format!(
                "a `{}` check is never `{}`",
                <&str>::from(c.resource),
                <&str>::from(c.decision)
            ),
            Self::AgentName(c) => c.describe(),
            Self::Cron(c) => c.describe(),
            Self::Duration(c) => c.describe(),
            Self::TurnSpan(c) => c.describe(),
            Self::Regex(c) => c.describe(),
            Self::EmptyProviderRole => "provider role cannot be empty".into(),
            Self::Card(c) => c.describe(),
            Self::Note(c) => c.describe(),
            Self::JsonShape(c) => format!(
                "expected JSON {}, got {}",
                c.expected
                    .iter()
                    .map(|s| <&str>::from(*s))
                    .collect::<Vec<_>>()
                    .join(" or "),
                <&str>::from(c.found)
            ),
            Self::JsonNumber(c) => format!(
                "JSON number {:?} cannot decode as {}: {}",
                c.text,
                <&str>::from(c.target),
                match c.cause {
                    JsonNumberFault::NotIntegerRepresentation =>
                        "not an accepted integer representation",
                    JsonNumberFault::OutOfRange => "out of range",
                    JsonNumberFault::NonFinite => "not finite",
                }
            ),
            Self::JsonMapKey(c) => format!(
                "JSON map key {:?} (token {:?}) cannot decode as {}: expected an unescaped numeric spelling valid for this type",
                c.text,
                c.lexeme,
                <&str>::from(c.target)
            ),
            Self::JsonString(JsonStringFailure::BorrowedRequired) => {
                "JSON string requires borrowing but contains escapes".into()
            }
            Self::JsonSyntax(c) => c.describe(),
            Self::Base64(c) => c.describe(),
            Self::FiniteBits(c) => format!("IEEE bits {} do not represent a finite float", c.bits),
            Self::OsStringPlatform(c) => format!(
                "cannot decode a {} OS string on {}",
                c.found.describe(),
                c.expected.describe()
            ),
            Self::Path(c) => c.describe(),
            Self::Trace(c) => c.describe(),
            Self::SealSpelling(c) => format!(
                "invalid seal {:?}: expected exactly 16 lowercase hexadecimal digits",
                c.text
            ),
            Self::ReservedEnvironment(c) => format!(
                "environment variable {:?} is reserved ({})",
                c.name,
                <&str>::from(c.reserved)
            ),
            Self::Via(c) => c.describe(),
            Self::DurationOverflow(c) => format!(
                "duration overflows: {} seconds and {} nanoseconds",
                c.seconds, c.nanos
            ),
            Self::CaptureOverrun(c) => format!(
                "a capture keeps {} of its stream, which wrote only {}: a kept prefix is never longer than the total",
                crate::text::plural(c.kept.to_u64(), "byte"),
                c.total
            ),
            Self::Timestamp(c) => format!("invalid timestamp {:?}: {}", c.text, c.detail),
            Self::UnresolvedRow(c) => c.describe(),
            Self::UnknownBuiltin(name) => {
                format!("the receiving runtime has no builtin `{name}`; a builtin crosses by name")
            }
            Self::InvalidResidual(c) => c.describe(),
            Self::OpenClosure(name) => {
                format!("a closure names `{name}`, which its row does not bind")
            }
            Self::TooDeep(limit) => format!(
                "the document nests more than {} deep",
                crate::text::plural(limit.to_u64(), "level")
            ),
            Self::UnorderedField(key) => format!(
                "field {key:?} sorts before the field above it; the fields of a record or map are sorted by key"
            ),
            Self::RecIndex(c) => c.describe(),
            Self::DanglingNode(c) => c.describe(),
            Self::UnguardedCycle(c) => c.describe(),
            Self::VariableConflict(c) => c.describe(),
            Self::SchemeNames(c) => c.describe(),
        }
    }
}

impl UnresolvedRow {
    #[must_use]
    pub fn describe(&self) -> String {
        let head = format!("names environment row {}", self.row);
        match &self.defect {
            RowDefect::Forward(before) => format!(
                "{head}, but rows are read in order and only the {} before it can be named; that row comes later",
                crate::text::plural(before.to_u64(), "row")
            ),
            RowDefect::Absent(rows) => format!(
                "{head}, but the image holds only {}",
                crate::text::plural(rows.to_u64(), "row")
            ),
        }
    }
}

impl InvalidResidual {
    #[must_use]
    pub fn describe(&self) -> String {
        let head = format!(
            "a residual of `{}` that supplied {} of its {} arguments",
            self.name, self.supplied, self.arity
        );
        match &self.defect {
            ResidualDefect::Saturated => {
                format!("{head} awaits nothing; a residual awaits at least one argument")
            }
            ResidualDefect::EnvironmentSize(found) => format!(
                "{head} captures {}; it must capture exactly one for the builtin and one per supplied argument",
                crate::text::plural(found.to_u64(), "binding")
            ),
            ResidualDefect::BuiltinUnbound => {
                format!("{head} captures no binding for the builtin itself")
            }
            ResidualDefect::BuiltinForeign => format!(
                "{head} binds its builtin to something other than the receiving runtime's `{}`",
                self.name
            ),
            ResidualDefect::ArgumentUnbound(argument) => {
                format!("{head} captures no binding for the supplied argument `{argument}`")
            }
        }
    }
}

impl RecIndex {
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "names member {} of a recursive group that has {}",
            self.index,
            crate::text::plural(self.members.to_u64(), "member")
        )
    }
}

impl NodeSort {
    const fn noun(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Computation => "computation",
        }
    }
}

impl DanglingNode {
    #[must_use]
    pub fn describe(&self) -> String {
        let sort = self.sort.noun();
        format!(
            "names {sort} node {}, but the type has only {}",
            self.id,
            crate::text::plural(self.nodes.to_u64(), &format!("{sort} node"))
        )
    }
}

impl UnguardedCycle {
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{} node {} lies on a cycle that passes through no list, map, record or variant; a type recurs only through data",
            self.sort.noun(),
            self.id
        )
    }
}

impl VariableConflict {
    #[must_use]
    pub fn describe(&self) -> String {
        let var = &self.var;
        match self.sort {
            VarSort::Value => {
                format!("writes value variable {var} at two nodes; a variable is one node")
            }
            VarSort::Computation => {
                format!("writes computation variable {var} at two nodes; a variable is one node")
            }
            VarSort::Row => format!(
                "writes row variable {var} with two depths or weaknesses; every tail it ends agrees on both"
            ),
        }
    }
}

impl SchemeNames {
    #[must_use]
    pub fn describe(&self) -> String {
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
            list(&self.bound),
            list(&self.schemed)
        )
    }
}

impl CardFailure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::NotCard(found) => format!("expected a card, got {}", found.describe()),
            Self::Empty => "card cannot be empty".into(),
        }
    }
}

impl NoteFailure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Empty => "note cannot be empty".into(),
            Self::TooLong(n) => format!("note has {} bytes; limit is {}", n.bytes, n.limit),
            Self::Multiline => "note must be a single line".into(),
        }
    }
}

impl Base64Failure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::InvalidByte(c) => format!("invalid base64 byte {} at index {}", c.byte, c.index),
            Self::InvalidLength(c) => format!("invalid base64 length {}", c.length),
            Self::InvalidLastSymbol(c) => format!(
                "invalid final base64 symbol {} at index {}",
                c.byte, c.index
            ),
            Self::InvalidPadding => "invalid base64 padding".into(),
        }
    }
}

impl LexicalPathFailure {
    #[must_use]
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Relative => "path must be absolute",
            Self::MalformedRoot => "malformed path root",
            Self::MoreThanRoot => "expected only a path root",
            Self::EntryName(c) => c.describe(),
            Self::ParentInPosition => "parent component is not a canonical position",
            Self::NonCanonicalPosition => "path position is not canonical",
            Self::NotWorkingDirectory(c) => match c.rules {
                PathRules::Posix => "working-directory path must be absolute",
                PathRules::Windows => "working-directory path must be absolute on a drive or share",
            },
        }
    }
}

impl PathDecodeFailure {
    #[must_use]
    pub fn describe(&self) -> String {
        format!("path {}: {}", self.shown, self.cause.describe())
    }
}

impl TraceDecodeFailure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::NonDirectorySpine => "path trace spine contains a non-directory".into(),
            Self::PositionMismatch(c) => format!(
                "path trace assembles {:?}, but claims {:?}",
                c.assembled, c.claimed
            ),
        }
    }
}

impl ViaFailure {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Empty => "a via names at least one upstream".into(),
            Self::EmptyTag => "an upstream tag is empty".into(),
            Self::DuplicateTag(c) => format!("upstream {:?} is given twice", c.tag),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonInputFailure {
    Syntax(JsonSyntaxFailure),
    Decode(DecodeFailure),
}
variant!(JsonInputFailure { Syntax(JsonSyntaxFailure): "syntax", Decode(DecodeFailure): "decode" });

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
pub struct JsonEncodeCauseNonUnicodePath {
    /// Escaped native spelling, including quotes.
    pub shown: String,
}
record!(JsonEncodeCauseNonUnicodePath { shown: "shown" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonEncodeCause {
    NonUnicodePath(JsonEncodeCauseNonUnicodePath),
}
variant!(JsonEncodeCause {
    NonUnicodePath(JsonEncodeCauseNonUnicodePath): "non-unicode-path",
});

impl JsonEncodeCause {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::NonUnicodePath(c) => format!(
                "path {} is not Unicode and cannot be encoded as JSON",
                c.shown
            ),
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
    pub fn describe(&self) -> String {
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
                "names environment row 18446744073709551615, but rows are read in order and only the 3 rows before it can be named; that row comes later",
            ),
            (
                RowDefect::Absent(Count::from_u64(1)),
                encoded(tag("absent", Some(Count::from_u64(1).encode()))),
                "names environment row 18446744073709551615, but the image holds only 1 row",
            ),
        ];
        for (defect, expected, description) in cases {
            check_projection(
                &DecodeCause::UnresolvedRow(UnresolvedRow { row: row(), defect }),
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
    fn invalid_residual_projects_name_arity_supplied_count_and_defect() {
        let encoded = |defect: FOValue| {
            tag(
                "invalid-residual",
                Some(FOValue::Map {
                    entries: vec![
                        ("arity".into(), Count::from_u64(2).encode()),
                        ("defect".into(), defect),
                        (
                            "name".into(),
                            FOValue::String {
                                value: "has".into(),
                            },
                        ),
                        ("supplied".into(), Count::from_u64(1).encode()),
                    ]
                    .into(),
                }),
            )
        };
        let cases = [
            (
                ResidualDefect::Saturated,
                tag("saturated", None),
                "a residual of `has` that supplied 1 of its 2 arguments awaits nothing; a residual awaits at least one argument",
            ),
            (
                ResidualDefect::EnvironmentSize(Count::from_u64(3)),
                tag("environment-size", Some(Count::from_u64(3).encode())),
                "a residual of `has` that supplied 1 of its 2 arguments captures 3 bindings; it must capture exactly one for the builtin and one per supplied argument",
            ),
            (
                ResidualDefect::BuiltinUnbound,
                tag("builtin-unbound", None),
                "a residual of `has` that supplied 1 of its 2 arguments captures no binding for the builtin itself",
            ),
            (
                ResidualDefect::BuiltinForeign,
                tag("builtin-foreign", None),
                "a residual of `has` that supplied 1 of its 2 arguments binds its builtin to something other than the receiving runtime's `has`",
            ),
            (
                ResidualDefect::ArgumentUnbound("arg0".into()),
                tag(
                    "argument-unbound",
                    Some(FOValue::String {
                        value: "arg0".into(),
                    }),
                ),
                "a residual of `has` that supplied 1 of its 2 arguments captures no binding for the supplied argument `arg0`",
            ),
        ];
        for (defect, encoded_defect, description) in cases {
            check_projection(
                &DecodeCause::InvalidResidual(InvalidResidual {
                    name: "has".into(),
                    arity: Count::from_u64(2),
                    supplied: Count::from_u64(1),
                    defect,
                }),
                &encoded(encoded_defect),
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
                DecodeCause::UnorderedField("a".into()),
                "field \"a\" sorts before the field above it; the fields of a record or map are sorted by key",
            ),
            (
                DecodeCause::RecIndex(RecIndex {
                    index: count(2),
                    members: count(2),
                }),
                "names member 2 of a recursive group that has 2 members",
            ),
            (
                DecodeCause::DanglingNode(DanglingNode {
                    sort: NodeSort::Computation,
                    id: count(5),
                    nodes: count(1),
                }),
                "names computation node 5, but the type has only 1 computation node",
            ),
            (
                DecodeCause::UnguardedCycle(UnguardedCycle {
                    sort: NodeSort::Value,
                    id: count(2),
                }),
                "value node 2 lies on a cycle that passes through no list, map, record or variant; a type recurs only through data",
            ),
            (
                DecodeCause::VariableConflict(VariableConflict {
                    sort: VarSort::Row,
                    var: count(3),
                }),
                "writes row variable 3 with two depths or weaknesses; every tail it ends agrees on both",
            ),
            (
                DecodeCause::VariableConflict(VariableConflict {
                    sort: VarSort::Value,
                    var: count(4),
                }),
                "writes value variable 4 at two nodes; a variable is one node",
            ),
            (
                DecodeCause::SchemeNames(SchemeNames {
                    bound: vec!["x".into(), "y".into()],
                    schemed: vec![],
                }),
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
    fn open_closure_projects_its_unbound_name() {
        check_projection(
            &DecodeCause::OpenClosure("x".into()),
            &tag("open-closure", Some(FOValue::String { value: "x".into() })),
            "a closure names `x`, which its row does not bind",
        );
    }

    #[test]
    fn decode_and_encode_paths_prepend_outer_context() {
        let path = vec![
            DataStep::Field("outer".into()),
            DataStep::Index(Count::from_u64(3)),
            DataStep::Payload("inner".into()),
        ];
        let decode = DecodeFailure::new(DecodeCause::EmptyProviderRole)
            .payload("inner")
            .index(Count::from_u64(3))
            .field("outer");
        let encode = JsonEncodeFailure::new(JsonEncodeCause::NonUnicodePath(
            JsonEncodeCauseNonUnicodePath {
                shown: "\"path\"".into(),
            },
        ))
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
            DecodeCause::FiniteBits(FiniteBitsFailure {
                bits: Count::from_u64(u64::MAX),
            }),
            DecodeCause::JsonNumber(JsonNumberFailure {
                text: "340282366920938463463374607431768211456".into(),
                target: JsonNumberTarget::U128,
                cause: JsonNumberFault::OutOfRange,
            }),
            DecodeCause::DurationOverflow(DurationOverflow {
                seconds: Count::from_u64(u64::MAX),
                nanos: u32::MAX,
            }),
            DecodeCause::Base64(Base64Failure::InvalidByte(Base64FailureInvalidByte {
                index: Count::from_u64(1_u64 << 63),
                byte: 255,
            })),
        ];
        for cause in causes {
            assert_eq!(DecodeCause::decode(&cause.clone().encode()), Ok(cause));
        }
    }
}
