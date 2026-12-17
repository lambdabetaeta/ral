//! Portable invalid failure facts.

use super::decode::{DecodeCause, DecodeFailure, JsonShape};
use super::io::IoCause;
use super::shared::{
    Count, CountRule, DataStep, Expected, Found, IntOrFloat, JsonSyntaxFailure, Number,
    NumberFault, NumberOrText, OpaqueKind, RegexFailure, ReservedVar, ShapeFailure,
    UnexpectedPayload, UnknownField, UnknownTag, Utf8Failure, ValueShape,
};
use crate::authority::grant::freeze::{Anchor, Place, Selector};
use crate::authority::grant::value::Target;
use crate::data::Finite;
use crate::path::{
    AbsolutePathRefusal, PathRules, RelativeSubpathRefusal, XdgKind, relative_suffix,
};
use crate::syntax::quote::quote_word;
use crate::text::{code, indefinite, near_names, plural};
use crate::ty::{RefusedArg, TAG_PREFIX};
use crate::{label, record, variant};
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidFailure {
    pub operation: String,
    pub path: Vec<DataStep>,
    pub cause: InvalidCause,
}
record!(InvalidFailure {
    operation: "operation",
    path: "path",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidCause {
    Shape(ShapeFailure),
    Arity {
        expected: CountRule,
        got: Count,
    },
    MissingField(String),
    UnknownField(UnknownField),
    UnknownTag(UnknownTag),
    MissingPayload(String),
    UnexpectedPayload(UnexpectedPayload),
    Range {
        value: Number,
        minimum: Number,
        maximum: Number,
    },
    AddressableRange {
        start: i64,
        end: i64,
    },
    HalfOpenRange {
        start: Count,
        end: Count,
    },
    NonData {
        leaf: OpaqueKind,
        nested: bool,
    },
    TitleRequired,
    Empty,
    Multiline(Count),
    Number {
        text: String,
        target: IntOrFloat,
        why: NumberFault,
    },
    NonIntegral(Finite),
    IntegerRange(Finite),
    EmptyPath,
    ReservedEnvironment(ReservedVar),
    ZeroStatus,
    /// Standard error's target, the file standard output already writes.
    SharedOutput(String),
    EchoUnit,
    Argv {
        found: Found,
        refused: RefusedArg,
    },
    Admission(AdmissionFailure),
    Decode(DecodeFailure),
    Path(PathFailure),
    Grant(GrantFailure),
    Codec(CodecFailure),
}
label!(RefusedArg);
variant!(InvalidCause {
    Shape(ShapeFailure): "shape",
    Arity { expected: "expected", got: "got" }: "arity",
    MissingField(String): "missing-field",
    UnknownField(UnknownField): "unknown-field",
    UnknownTag(UnknownTag): "unknown-tag",
    MissingPayload(String): "missing-payload",
    UnexpectedPayload(UnexpectedPayload): "unexpected-payload",
    Range { value: "value", minimum: "minimum", maximum: "maximum" }: "range",
    AddressableRange { start: "start", end: "end" }: "addressable-range",
    HalfOpenRange { start: "start", end: "end" }: "half-open-range",
    NonData { leaf: "leaf", nested: "nested" }: "non-data",
    TitleRequired: "title-required",
    Empty: "empty",
    Multiline(Count): "multiline",
    Number { text: "text", target: "target", why: "why" }: "number",
    NonIntegral(Finite): "non-integral",
    IntegerRange(Finite): "integer-range",
    EmptyPath: "empty-path",
    ReservedEnvironment(ReservedVar): "reserved-environment",
    ZeroStatus: "zero-status",
    SharedOutput(String): "shared-output",
    EchoUnit: "echo-unit",
    Argv { found: "found", refused: "refused" }: "argv",
    Admission(AdmissionFailure): "admission",
    Decode(DecodeFailure): "decode",
    Path(PathFailure): "path",
    Grant(GrantFailure): "grant",
    Codec(CodecFailure): "codec",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionFailure {
    pub pointer: String,
    pub cause: AdmissionCause,
}
record!(AdmissionFailure {
    pointer: "pointer",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionCause {
    Uses {
        found: Found,
        expected: Expected,
    },
    NoField(String),
    ExtraField {
        field: String,
        fields: Vec<String>,
    },
    Shares {
        other: String,
        other_side: NumberOrText,
        side: NumberOrText,
    },
}
variant!(AdmissionCause {
    Uses { found: "found", expected: "expected" }: "uses",
    NoField(String): "no-field",
    ExtraField { field: "field", fields: "fields" }: "extra-field",
    Shares { other: "other", other_side: "other-side", side: "side" }: "shares",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum AdmissionAdvice {
    NumericConversion,
    DecoderHasNoVariants,
}
label!(AdmissionAdvice);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Vocabulary {
    Place,
    ExecTarget,
    DirTarget,
    Net,
    Gpu,
    Editor,
    Shell,
    Setting,
    HookEvent,
}
label!(Vocabulary);

label!(AbsolutePathRefusal);
label!(RelativeSubpathRefusal);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum HomeClassification {
    Relative,
    Absolute,
}
label!(HomeClassification);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum MissingGrantAnchor {
    Home,
    Scratch,
}
label!(MissingGrantAnchor);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum WorldRelation {
    Root,
    Home,
    AncestorOfHome,
}
label!(WorldRelation);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeSigilFailure {
    Tilde(String),
    Xdg { kind: XdgKind, suffix: String },
    UnknownXdg(String),
}
variant!(RuntimeSigilFailure {
    Tilde(String): "tilde",
    Xdg { kind: "kind", suffix: "suffix" }: "xdg",
    UnknownXdg(String): "unknown-xdg",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitPointerFailure {
    NoGitdirLine,
    Unclaimed(String),
    Unreadable(Box<IoCause>),
}
variant!(GitPointerFailure {
    NoGitdirLine: "no-gitdir-line",
    Unclaimed(String): "unclaimed",
    Unreadable(Box<IoCause>): "unreadable",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathFailure {
    NotUnicode(String),
    NotWorkingDirectory {
        /// Escaped native spelling, including quotes.
        path: String,
        rules: PathRules,
    },
    /// Escaped native spelling, including quotes.
    NoProcessCwd(String),
    Glob {
        pattern: String,
        cause: GlobFailure,
    },
}
variant!(PathFailure {
    NotUnicode(String): "not-unicode",
    NotWorkingDirectory { path: "path", rules: "rules" }: "not-working-directory",
    NoProcessCwd(String): "no-process-cwd",
    Glob { pattern: "pattern", cause: "cause" }: "glob",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobFailure {
    ParentAfterWildcard,
    HiddenOnly(String),
    Syntax { component: String, detail: String },
}
variant!(GlobFailure {
    ParentAfterWildcard: "parent-after-wildcard",
    HiddenOnly(String): "hidden-only",
    Syntax { component: "component", detail: "detail" }: "syntax",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantFailure {
    UnknownVocabulary {
        vocabulary: Vocabulary,
        tag: String,
        offered: Vec<String>,
    },
    BareNameRequired(String),
    ProgramIsDirectory(Target),
    RootExclusion(Place),
    Unwalkable {
        place: Place,
        cause: Box<IoCause>,
    },
    GitPointer {
        path: String,
        cause: GitPointerFailure,
    },
    OutsideHome {
        anchor: Anchor,
        written: String,
        resolved: String,
        home: String,
        xdg: Option<String>,
        classification: HomeClassification,
    },
    RelativeAnchor {
        anchor: Anchor,
        path: String,
    },
    AbsolutePath {
        raw: String,
        cause: AbsolutePathRefusal,
    },
    Subpath {
        anchor: Anchor,
        raw: String,
        cause: RelativeSubpathRefusal,
    },
    RuntimeSigil(RuntimeSigilFailure),
    MissingAnchor(MissingGrantAnchor),
    WorldSelector {
        selector: Selector,
        requested: String,
        relation: WorldRelation,
    },
    EmptyPathSelector,
}
variant!(GrantFailure {
    UnknownVocabulary { vocabulary: "vocabulary", tag: "tag", offered: "offered" }: "unknown-vocabulary",
    BareNameRequired(String): "bare-name-required",
    ProgramIsDirectory(Target): "program-is-directory",
    RootExclusion(Place): "root-exclusion",
    Unwalkable { place: "place", cause: "cause" }: "unwalkable",
    GitPointer { path: "path", cause: "cause" }: "git-pointer",
    OutsideHome { anchor: "anchor", written: "written", resolved: "resolved", home: "home", xdg: "xdg", classification: "classification" }: "outside-home",
    RelativeAnchor { anchor: "anchor", path: "path" }: "relative-anchor",
    AbsolutePath { raw: "raw", cause: "cause" }: "absolute-path",
    Subpath { anchor: "anchor", raw: "raw", cause: "cause" }: "subpath",
    RuntimeSigil(RuntimeSigilFailure): "runtime-sigil",
    MissingAnchor(MissingGrantAnchor): "missing-anchor",
    WorldSelector { selector: "selector", requested: "requested", relation: "relation" }: "world-selector",
    EmptyPathSelector: "empty-path-selector",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Utf8Subject {
    Input,
    CapturedOutput,
    Path(String),
}
variant!(Utf8Subject {
    Input: "input",
    CapturedOutput: "captured-output",
    Path(String): "path",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecJsonNumberFailure {
    pub text: String,
    pub cause: JsonValueNumberCause,
}
record!(CodecJsonNumberFailure {
    text: "text",
    cause: "cause"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum JsonValueNumberCause {
    OutOfI64,
    NonFinite,
}
label!(JsonValueNumberCause);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValueFailure {
    Syntax(JsonSyntaxFailure),
    Number(CodecJsonNumberFailure),
}
variant!(JsonValueFailure {
    Syntax(JsonSyntaxFailure): "syntax",
    Number(CodecJsonNumberFailure): "number",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonPointerCause {
    MissingMember(Vec<String>),
    NoElement(Count),
    Scalar(JsonShape),
}
variant!(JsonPointerCause {
    MissingMember(Vec<String>): "missing-member",
    NoElement(Count): "no-element",
    Scalar(JsonShape): "scalar",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum LiteralOrRegex {
    Literal,
    Regex,
}
label!(LiteralOrRegex);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecFailure {
    Utf8 {
        subject: Utf8Subject,
        cause: Utf8Failure,
    },
    JsonSyntax(JsonSyntaxFailure),
    JsonNumber(CodecJsonNumberFailure),
    JsonPointer {
        at: String,
        token: String,
        cause: JsonPointerCause,
    },
    JsonLine {
        line: Count,
        cause: JsonValueFailure,
    },
    CsvDuplicateHeader(String),
    CsvNoColumns,
    CsvKeys {
        has_row: Count,
        lacks_row: Count,
        key: String,
    },
    CsvCell {
        row: Count,
        key: String,
        found: ValueShape,
    },
    CsvRead(CsvReadFailure),
    CsvFinalize(IoCause),
    NotJson {
        leaf: OpaqueKind,
        nested: bool,
    },
    PosixSplit,
    PosixQuoteNul,
    PosixQuoteUnclassified(String),
    Regex(RegexFailure),
    MatchCount {
        kind: LiteralOrRegex,
        pattern: String,
        matches: Count,
    },
    EmptyReplacementPattern,
}
variant!(CodecFailure {
    Utf8 { subject: "subject", cause: "cause" }: "utf8",
    JsonSyntax(JsonSyntaxFailure): "json-syntax",
    JsonNumber(CodecJsonNumberFailure): "json-number",
    JsonPointer { at: "at", token: "token", cause: "cause" }: "json-pointer",
    JsonLine { line: "line", cause: "cause" }: "json-line",
    CsvDuplicateHeader(String): "csv-duplicate-header",
    CsvNoColumns: "csv-no-columns",
    CsvKeys { has_row: "has-row", lacks_row: "lacks-row", key: "key" }: "csv-keys",
    CsvCell { row: "row", key: "key", found: "found" }: "csv-cell",
    CsvRead(CsvReadFailure): "csv-read",
    CsvFinalize(IoCause): "csv-finalize",
    NotJson { leaf: "leaf", nested: "nested" }: "not-json",
    PosixSplit: "posix-split",
    PosixQuoteNul: "posix-quote-nul",
    PosixQuoteUnclassified(String): "posix-quote-unclassified",
    Regex(RegexFailure): "regex",
    MatchCount { kind: "kind", pattern: "pattern", matches: "matches" }: "match-count",
    EmptyReplacementPattern: "empty-replacement-pattern",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvPosition {
    pub byte: Count,
    pub line: Count,
    pub record: Count,
}
record!(CsvPosition {
    byte: "byte",
    line: "line",
    record: "record"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvReadFailure {
    Io(IoCause),
    Utf8 {
        position: Option<CsvPosition>,
        field: Count,
        valid_up_to: Count,
    },
    UnequalLengths {
        position: Option<CsvPosition>,
        expected: Count,
        got: Count,
    },
    Unclassified(String),
}
variant!(CsvReadFailure {
    Io(IoCause): "io",
    Utf8 { position: "position", field: "field", valid_up_to: "valid-up-to" }: "utf8",
    UnequalLengths { position: "position", expected: "expected", got: "got" }: "unequal-lengths",
    Unclassified(String): "unclassified",
});

impl InvalidFailure {
    pub(crate) fn describe(&self) -> String {
        if let ([DataStep::Index(index)], InvalidCause::Argv { found, .. }) =
            (self.path.as_slice(), &self.cause)
        {
            return format!(
                "cannot pass {} as argument at index {index} to `{}`",
                found.describe(),
                self.operation
            );
        }
        let mut context = format!("{}: ", self.operation);
        let _ = super::decode::write_path(&self.path, &mut context);
        context.push_str(&self.intrinsic_description());
        context
    }
}

impl InvalidCause {
    fn describe(&self) -> String {
        match self {
            Self::Shape(shape) => shape.describe(),
            Self::Arity { expected, got } => {
                let (rule, count) = match *expected {
                    CountRule::Exactly(count) => ("exactly", count),
                    CountRule::AtLeast(count) => ("at least", count),
                };
                format!(
                    "expected {rule} {}, got {got}",
                    plural(count.to_u64(), "argument")
                )
            }
            Self::MissingField(name) => format!("missing required field {name:?}"),
            Self::UnknownField(field) => {
                let near = near_names(&field.field, field.offered.iter().map(String::as_str), 2);
                let suggestion = match near.as_slice() {
                    [nearest] => Some(*nearest),
                    [nearest, next]
                        if strsim::damerau_levenshtein(&field.field, nearest)
                            < strsim::damerau_levenshtein(&field.field, next) =>
                    {
                        Some(*nearest)
                    }
                    _ => None,
                };
                format!(
                    "unknown field {:?}; offered: {}{}",
                    field.field,
                    field.offered.join(", "),
                    suggestion
                        .map_or_else(String::new, |name| format!(" (did you mean '{name}'?)"))
                )
            }
            Self::UnknownTag(tag) => format!(
                "unknown tag {:?}; offered: {}",
                tag.tag,
                tag.offered.join(", ")
            ),
            Self::MissingPayload(tag) => format!("tag {tag:?} needs a value"),
            Self::UnexpectedPayload(payload) => format!(
                "tag {:?} takes no value; got {}",
                payload.tag,
                payload.found.describe()
            ),
            Self::Range {
                value,
                minimum,
                maximum,
            } => match (*minimum, *maximum) {
                (Number::Int(min), Number::Int(i64::MAX)) if min > i64::MIN => {
                    format!("must be at least {min}, got {}", number_description(*value))
                }
                (Number::Int(i64::MIN), Number::Int(max)) if max < i64::MAX => {
                    format!("must be at most {max}, got {}", number_description(*value))
                }
                _ => format!(
                    "{} is outside {}..={}",
                    number_description(*value),
                    number_description(*minimum),
                    number_description(*maximum)
                ),
            },
            Self::AddressableRange { start, end } => {
                format!("range {start}..{end} cannot be addressed")
            }
            Self::HalfOpenRange { start, end } => format!(
                "end must be greater than start (the range [start, end) is half-open), got start={start}, end={end}"
            ),
            Self::NonData { leaf, nested } => {
                if *nested {
                    format!(
                        "expected plain data, but the value contains {}",
                        indefinite(<&str>::from(*leaf))
                    )
                } else {
                    format!(
                        "expected plain data, found {}",
                        indefinite(<&str>::from(*leaf))
                    )
                }
            }
            Self::TitleRequired => "a title is required".into(),
            Self::Empty => "must not be empty".into(),
            Self::Multiline(lines) => format!("expected one line, got {lines} lines"),
            Self::Number { text, target, why } => {
                let text = text.escape_debug();
                match (*target, *why) {
                    (IntOrFloat::Int, NumberFault::Syntax) => {
                        format!("'{text}' is not a valid integer")
                    }
                    (IntOrFloat::Int, NumberFault::OutOfRange) => {
                        format!("integer '{text}' is outside the integer range")
                    }
                    (IntOrFloat::Float, NumberFault::Syntax) => {
                        format!("'{text}' is not a valid number")
                    }
                    (_, NumberFault::NonFinite) => format!("'{text}' is not a finite number"),
                    (IntOrFloat::Float, NumberFault::OutOfRange) => {
                        format!("number '{text}' is outside the Float range")
                    }
                }
            }
            Self::NonIntegral(number) => format!("{number} is not integral"),
            Self::IntegerRange(number) => format!("{number} is outside the integer range"),
            Self::EmptyPath => "a path must not be empty".into(),
            Self::ReservedEnvironment(var) => format!(
                "environment variable {} is reserved",
                match var {
                    ReservedVar::Pwd => "PWD",
                    ReservedVar::Oldpwd => "OLDPWD",
                }
            ),
            Self::ZeroStatus => "a failure's status is 1 to 255; 0 is success".to_owned(),
            Self::SharedOutput(path) => {
                format!("standard output is already redirected to the file {path:?}")
            }
            Self::EchoUnit => "cannot print Unit".into(),
            Self::Argv { found, .. } => format!("cannot pass {} as an argument", found.describe()),
            Self::Admission(cause) => cause.describe(),
            Self::Decode(cause) => cause.describe(),
            Self::Path(cause) => cause.describe(),
            Self::Grant(cause) => cause.describe(),
            Self::Codec(cause) => cause.describe(),
        }
    }
}

impl AdmissionFailure {
    pub(crate) fn describe(&self) -> String {
        let place = if self.pointer.is_empty() {
            "the value".to_owned()
        } else {
            format!("the value at `{}`", self.pointer)
        };
        match &self.cause {
            AdmissionCause::Uses { found, expected } => format!(
                "{place} is {}, but this script uses it as {}",
                found.describe(),
                expected.describe()
            ),
            AdmissionCause::NoField(name) => {
                format!("{place} has no field {name:?}, which this script reads")
            }
            AdmissionCause::ExtraField { field, fields } => {
                let fields = if fields.is_empty() {
                    "no fields".into()
                } else {
                    format!(
                        "exactly the fields {}",
                        fields
                            .iter()
                            .map(|field| format!("{field:?}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                format!(
                    "{place} has a field {field:?}, but this script uses it as a record with {fields}"
                )
            }
            AdmissionCause::Shares {
                other,
                other_side,
                side,
            } => {
                let at = |pointer: &str| {
                    if pointer.is_empty() {
                        "the whole value".to_owned()
                    } else {
                        code(pointer)
                    }
                };
                let label = |side| match side {
                    NumberOrText::Number => "a number",
                    NumberOrText::Text => "text",
                };
                format!(
                    "{} is {} and {} is {}, and this script compares them",
                    at(other),
                    label(*other_side),
                    at(&self.pointer),
                    label(*side)
                )
            }
        }
    }
}

impl Vocabulary {
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Place => "place",
            Self::ExecTarget => "exec target",
            Self::DirTarget => "place or a selector",
            Self::Net => "net mode",
            Self::Gpu => "GPU mode",
            Self::Editor | Self::Shell => "verb",
            Self::Setting => "setting",
            Self::HookEvent => "hook event",
        }
    }

    pub(crate) fn miss(self, tag: &str) -> Option<String> {
        const FS_TAKES: &str = "fs lists take places such as `` `absolute `` or `` `cwd ``";
        match self {
            Self::Place => match tag {
                "name" | "dir" => Some(format!(
                    "`` `name `` and `` `dir `` belong in an exec list; {FS_TAKES}"
                )),
                _ if tag.parse::<Selector>().is_ok() => Some(format!(
                    "`` `{tag} `` names directories to run programs from, so it belongs in an exec list \
                     as `` `dir `{tag} ``; {FS_TAKES}"
                )),
                _ => None,
            },
            Self::ExecTarget => tag.parse::<Selector>().is_ok().then(|| {
                format!("`` `{tag} `` names directories to run programs from; write `` `dir `{tag} ``")
            }),
            Self::DirTarget => match tag {
                "name" => Some(
                    "`` `dir `` takes a place or a selector; write `` `name git `` in the list itself for a command"
                        .into(),
                ),
                "dir" => Some("`` `dir `` does not nest; write `` `dir `cwd tools ``".into()),
                _ => None,
            },
            Self::Net
            | Self::Gpu
            | Self::Editor
            | Self::Shell
            | Self::Setting
            | Self::HookEvent => None,
        }
    }
}

impl MissingGrantAnchor {
    fn describe(self) -> String {
        match self {
            Self::Home => format!(
                "HOME is unset, so {} and {} places in the policy can't be resolved.  Set HOME in the environment, or replace the home-relative places in the policy with {} paths.",
                code("`home"),
                code("`xdg-*"),
                code("`absolute")
            ),
            Self::Scratch => format!(
                "this session has no scratch directory, so {} places in the policy can't be resolved.  Replace them with {} paths.",
                code("`scratch"),
                code("`absolute")
            ),
        }
    }
}

impl WorldRelation {
    fn describe(self) -> &'static str {
        match self {
            Self::Root => "the filesystem root",
            Self::Home => "the home directory itself",
            Self::AncestorOfHome => "an ancestor of the home directory",
        }
    }
}

impl RuntimeSigilFailure {
    fn describe(&self) -> String {
        match self {
            Self::Tilde(suffix) => {
                let suffix = relative_suffix(suffix, PathRules::Windows);
                let rest = if suffix.is_empty() {
                    ".".into()
                } else {
                    quote_word(suffix)
                };
                format!(
                    "'~' is not expanded in a grant; for a path under the home directory write {}",
                    code(&format!("`home {rest}"))
                )
            }
            Self::Xdg { kind, suffix } => {
                let suffix = relative_suffix(suffix, PathRules::Windows);
                let rest = if suffix.is_empty() {
                    ".".into()
                } else {
                    quote_word(suffix)
                };
                format!(
                    "{} is not expanded in a grant; write {}",
                    code(&format!("`xdg:{}", <&str>::from(*kind))),
                    code(&format!("`{} {rest}", Anchor::Xdg(*kind).tag()))
                )
            }
            Self::UnknownXdg(token) => format!(
                "unknown xdg token '{token}'; the places are {}. Did you mean one of those?",
                XdgKind::VARIANTS
                    .iter()
                    .map(|&kind| code(&format!("`{}", Anchor::Xdg(kind).tag())))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl PathFailure {
    pub fn describe(&self) -> String {
        match self {
            Self::NotUnicode(shown) => format!("{shown} is not UTF-8"),
            Self::NotWorkingDirectory { path, rules } => format!(
                "{path} cannot be a working directory: it is not an absolute path{}",
                match rules {
                    PathRules::Posix => "",
                    PathRules::Windows => " on a drive or a share",
                }
            ),
            Self::NoProcessCwd(path) => {
                format!("cannot resolve {path}: the process has no working directory")
            }
            Self::Glob { pattern, cause } => {
                format!("{}: {}", code(&quote_word(pattern)), cause.describe())
            }
        }
    }
}

impl GlobFailure {
    fn describe(&self) -> String {
        match self {
            Self::ParentAfterWildcard => "'..' climbs only before the first wildcard".to_owned(),
            Self::HiddenOnly(component) => format!(
                "a wildcard never matches a name starting with '.', and {} matches nothing else",
                code(&quote_word(component))
            ),
            Self::Syntax { component, detail } => {
                format!(
                    "{} is not a valid pattern: {detail}",
                    code(&quote_word(component))
                )
            }
        }
    }
}

impl GrantFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::UnknownVocabulary {
                vocabulary,
                tag,
                offered,
            } => {
                let known = offered
                    .iter()
                    .map(|tag| format!("{TAG_PREFIX}{tag}"))
                    .collect::<Vec<_>>();
                let nearest = near_names(
                    tag,
                    known.iter().map(|tag| tag.trim_start_matches(TAG_PREFIX)),
                    1,
                );
                let near = known
                    .iter()
                    .filter(|tag| nearest.contains(&tag.trim_start_matches(TAG_PREFIX)))
                    .collect::<Vec<_>>();
                let suggestion = match near[..] {
                    [near] if vocabulary.miss(tag).is_none() => {
                        format!(" (did you mean {}?)", code(near))
                    }
                    _ => String::new(),
                };
                let noun = indefinite(vocabulary.noun());
                format!(
                    "{} is not {noun}; {noun} is one of {}{suggestion}",
                    code(&format!("{TAG_PREFIX}{tag}")),
                    known
                        .iter()
                        .map(|tag| code(tag))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Self::BareNameRequired(name) => format!(
                "{} takes a bare command name, not {}",
                code("`name"),
                quote_word(name)
            ),
            Self::ProgramIsDirectory(Target::File(place))
                if place.anchor == Anchor::Absolute && place.payload == "/" =>
            {
                "'/' is the filesystem root, a directory, so as an exec target it names a binary that cannot exist".into()
            }
            Self::ProgramIsDirectory(target) => format!(
                "{} is a directory, so as an exec target it names a binary that cannot exist",
                code(&target.to_string())
            ),
            Self::RootExclusion(place) => format!(
                "'{}' is the filesystem root, and excluding the root excludes every path",
                place.payload
            ),
            Self::Unwalkable { place, cause } => format!(
                "ral cannot resolve '{}', which the grant names: {}",
                place.payload,
                cause.describe()
            ),
            Self::GitPointer { path, cause } => {
                let gitdir = code("`gitdir");
                match cause {
                    GitPointerFailure::Unclaimed(target) => format!(
                        "the .git file at '{path}' points at '{target}', but that directory does not name this working tree back, so {gitdir} will not grant it; a pointer written inside the tree would otherwise choose the grant."
                    ),
                    GitPointerFailure::NoGitdirLine => format!(
                        "the .git entry at '{path}' is a file with no `gitdir:` line, so there is no git directory for {gitdir} to name."
                    ),
                    GitPointerFailure::Unreadable(cause) => format!(
                        "the .git file at '{path}' cannot be read ({}), so {gitdir} cannot say which git directory the grant covers.",
                        cause.describe()
                    ),
                }
            }
            Self::OutsideHome {
                anchor,
                written,
                resolved,
                home,
                xdg,
                classification,
            } => {
                let anchor_code = code(&format!("`{}", anchor.tag()));
                let var = match anchor {
                    Anchor::Xdg(kind) => kind.env_var().into(),
                    _ => anchor.tag(),
                };
                let clause = match xdg {
                    None => format!(
                        "{var} is unset, so the default base was used. Is HOME ({home:?}) set correctly?"
                    ),
                    Some(value) => format!(
                        "{var}={value:?}: set it to a subpath of an absolute HOME, unset it to use the default base, or replace {anchor_code} in the policy with an {} path.",
                        code("`absolute")
                    ),
                };
                let via = if written == resolved {
                    String::new()
                } else {
                    format!(" (written {written:?})")
                };
                match classification {
                    HomeClassification::Absolute => format!(
                        "{anchor_code} resolves to {resolved:?}{via}, outside HOME ({home:?}); refusing to widen the grant.  {clause}"
                    ),
                    HomeClassification::Relative => format!(
                        "{anchor_code} resolves to {resolved:?}{via}, but HOME ({home:?}) is relative, so containment cannot be established; refusing to widen the grant. Set HOME to an absolute path.  {clause}"
                    ),
                }
            }
            Self::RelativeAnchor { anchor, path } => format!(
                "{} freezes to the relative path '{path}'; an anchor must be absolute. Is HOME or TMPDIR relative?",
                code(&format!("`{}", anchor.tag()))
            ),
            Self::AbsolutePath { raw, cause } => {
                let word = quote_word(raw);
                match cause {
                    AbsolutePathRefusal::Malformed => format!(
                        "{word} is no well-formed UNC or verbatim path; a UNC path needs a server and a share, as in '\\\\server\\share\\x'; a verbatim path is '\\\\?\\C:\\x' or '\\\\?\\UNC\\server\\share\\x'.  A '?' is no server name, '.' and '..' are neither a server nor a share name, and device paths are not accepted"
                    ),
                    AbsolutePathRefusal::MixedHead => format!(
                        "{word} opens with two different separators, which Windows reads as a UNC or device path and POSIX does not"
                    ),
                    AbsolutePathRefusal::NtObject => format!("{word} is an NT object-manager path"),
                    AbsolutePathRefusal::Driveless => format!("{word} names no drive"),
                    AbsolutePathRefusal::DriveRelative => format!("{word} is drive-relative"),
                    AbsolutePathRefusal::ForeignOrRelative => {
                        format!("{word} is not an absolute path")
                    }
                }
            }
            Self::Subpath { anchor, raw, cause } => {
                let tag = anchor.tag();
                let this = code(&format!("`{tag}"));
                let word = quote_word(raw);
                let drive = code("`absolute 'C:\\…'");
                match cause {
                    RelativeSubpathRefusal::Empty => format!(
                        "{this} needs a path; write {} for the anchor itself",
                        code(&format!("`{tag} ."))
                    ),
                    RelativeSubpathRefusal::Drive => {
                        format!("{this} takes a relative path, not {word}; a drive belongs in {drive}")
                    }
                    RelativeSubpathRefusal::MixedHead => format!(
                        "{this} takes a relative path, not {word}, which opens with two different separators"
                    ),
                    RelativeSubpathRefusal::Rooted => format!(
                        "{this} takes a relative path, not {word}; for {word} write {}",
                        code(&format!("`absolute {word}"))
                    ),
                    RelativeSubpathRefusal::NtObject => format!(
                        "{this} takes a relative path, not {word}, an NT object-manager path, which no grant can name"
                    ),
                    RelativeSubpathRefusal::Driveless => format!(
                        "{this} takes a relative path, not {word}, which names no drive; a drive belongs in {drive}"
                    ),
                }
            }
            Self::RuntimeSigil(value) => value.describe(),
            Self::MissingAnchor(value) => value.describe(),
            Self::WorldSelector {
                selector,
                requested,
                relation,
            } => format!(
                "{requested} resolves to {}, so {} would run and read all of it.",
                relation.describe(),
                code(&format!("`dir `{selector}", selector = selector.name()))
            ),
            Self::EmptyPathSelector => format!(
                "{} expands to zero absolute directories; PATH is empty, unset, or contains only relative entries",
                code("`path")
            ),
        }
    }
}

impl CodecJsonNumberFailure {
    fn describe(&self) -> String {
        match self.cause {
            JsonValueNumberCause::OutOfI64 => format!(
                "integer {} is outside the supported integer range",
                self.text
            ),
            JsonValueNumberCause::NonFinite => format!(
                "number {} is not representable as a finite Float",
                self.text
            ),
        }
    }
}

impl JsonValueFailure {
    fn describe(&self) -> String {
        match self {
            Self::Syntax(value) => value.describe(),
            Self::Number(value) => value.describe(),
        }
    }
}

impl LiteralOrRegex {
    fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl CodecFailure {
    fn describe(&self) -> String {
        match self {
            Self::Utf8 { subject, cause } => match subject {
                Utf8Subject::Input => format!("input is not valid UTF-8: {}", cause.describe()),
                Utf8Subject::CapturedOutput => format!(
                    "captured output is not valid UTF-8 text: {}",
                    cause.describe()
                ),
                Utf8Subject::Path(path) => {
                    format!("'{path}' is not valid UTF-8: {}", cause.describe())
                }
            },
            Self::JsonSyntax(value) => value.describe(),
            Self::JsonNumber(value) => value.describe(),
            Self::JsonPointer { at, token, cause } => {
                let here = if at.is_empty() {
                    "the document".into()
                } else {
                    format!("`{at}`")
                };
                match cause {
                    JsonPointerCause::MissingMember(keys) => format!(
                        "{here} has no member `{token}`; its keys are {}",
                        if keys.is_empty() {
                            "none".into()
                        } else {
                            keys.iter()
                                .map(|key| format!("`{key}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    ),
                    JsonPointerCause::NoElement(count) => format!(
                        "{here} has {}, none numbered `{token}`",
                        plural(count.to_u64(), "element")
                    ),
                    JsonPointerCause::Scalar(shape) => format!(
                        "{here} is {}, which has nothing at `{token}`",
                        match shape {
                            JsonShape::Null => "null",
                            JsonShape::Bool => "a boolean",
                            JsonShape::Number => "a number",
                            JsonShape::String => "text",
                            JsonShape::Array => "an array",
                            JsonShape::Object => "an object",
                        }
                    ),
                }
            }
            Self::JsonLine { line, cause } => format!("input line {line}: {}", cause.describe()),
            Self::CsvDuplicateHeader(value) => format!("duplicate header column {value:?}"),
            Self::CsvNoColumns => {
                "the row at index 0 has no keys, and CSV cannot write a row of no columns"
                    .to_owned()
            }
            Self::CsvKeys {
                has_row,
                lacks_row,
                key,
            } => format!(
                "the row at index {has_row} has the key {key:?}, but the row at index {lacks_row} does not"
            ),
            Self::CsvCell { row, key, found } => format!(
                "the cell `{key}` of the row at index {row} is {}; a CSV cell is text, a number or a boolean",
                found.describe()
            ),
            Self::CsvRead(value) => value.describe(),
            Self::CsvFinalize(value) => format!("CSV finalization failed: {}", value.describe()),
            Self::NotJson { leaf, nested } => {
                if *nested {
                    format!(
                        "cannot encode a value containing {} as JSON",
                        indefinite(<&str>::from(*leaf))
                    )
                } else {
                    format!("cannot encode {} as JSON", indefinite(<&str>::from(*leaf)))
                }
            }
            Self::PosixSplit => "unclosed quote or trailing escape".to_owned(),
            Self::PosixQuoteNul => {
                "cannot quote a string containing NUL for a POSIX shell".to_owned()
            }
            Self::PosixQuoteUnclassified(value) => {
                format!("posix quote unclassified: {value}")
            }
            Self::Regex(value) => value.describe(),
            Self::MatchCount {
                kind,
                pattern,
                matches,
            } => format!(
                "{} pattern {pattern:?} matches {}",
                kind.describe(),
                plural(matches.to_u64(), "time")
            ),
            Self::EmptyReplacementPattern => "'from' must be non-empty".to_owned(),
        }
    }
}

impl CsvPosition {
    fn describe(&self) -> String {
        format!(
            "byte: {}, line: {}, record: {}",
            self.byte, self.line, self.record
        )
    }
}

impl CsvReadFailure {
    fn describe(&self) -> String {
        match self {
            Self::Io(value) => format!("CSV reading failed: {}", value.describe()),
            Self::Utf8 {
                position,
                field,
                valid_up_to,
            } => {
                let position = position.as_ref().map_or_else(String::new, |position| {
                    format!(" ({})", position.describe())
                });
                format!(
                    "CSV field {field} is not valid UTF-8 at byte offset {valid_up_to}{position}"
                )
            }
            Self::UnequalLengths {
                position,
                expected,
                got,
            } => {
                let subject = position.as_ref().map_or_else(
                    || "a CSV record".into(),
                    |position| format!("line {}", position.line),
                );
                let position = position.as_ref().map_or_else(String::new, |position| {
                    format!(" (byte {}, record {})", position.byte, position.record)
                });
                format!(
                    "{subject} has {}, but the header has {}{position}",
                    plural(got.to_u64(), "field"),
                    plural(expected.to_u64(), "field")
                )
            }
            Self::Unclassified(value) => format!("CSV reading failed: {value}"),
        }
    }
}

fn nonnegative_index_range(minimum: Number, maximum: Number) -> bool {
    matches!((minimum, maximum), (Number::Int(0), Number::Int(i64::MAX)))
}

/// Whether `name`, one name of a glob, leaves a `{…}` or `[…]` group open:
/// a group the pattern wrote across a separator.
fn opens_a_group(name: &str) -> bool {
    let count = |c| name.matches(c).count();
    count('{') > count('}') || count('[') > count(']')
}

fn number_description(number: Number) -> String {
    match number {
        Number::Int(n) => n.to_string(),
        Number::Float(n) => n.to_string(),
    }
}

impl AdmissionFailure {
    pub(crate) fn advice(&self) -> Option<AdmissionAdvice> {
        match &self.cause {
            AdmissionCause::Uses { found, expected } => {
                let numeric = match expected {
                    Expected::Shape(ValueShape::Int) => matches!(found, Found::Float(_)),
                    Expected::Shape(ValueShape::Float) => matches!(found, Found::Int(_)),
                    _ => false,
                };
                if numeric {
                    return Some(AdmissionAdvice::NumericConversion);
                }
                (matches!(
                    expected,
                    Expected::Shape(ValueShape::Variant) | Expected::Tags(_)
                ) && !matches!(found, Found::Variant(_)))
                .then_some(AdmissionAdvice::DecoderHasNoVariants)
            }
            AdmissionCause::NoField(_)
            | AdmissionCause::ExtraField { .. }
            | AdmissionCause::Shares { .. } => None,
        }
    }
}

impl AdmissionAdvice {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::NumericConversion => {
                "JSON has one number type, and ral reads a whole number as an Int and a number with a fraction as a Float; `float` or `int` at the use accepts the other"
            }
            Self::DecoderHasNoVariants => {
                "a decoder produces no variants: a tag is matched only on a value the program built, or one a host answered"
            }
        }
    }
}

impl InvalidFailure {
    pub fn new(operation: String, cause: InvalidCause) -> Self {
        Self {
            operation,
            path: Vec::new(),
            cause,
        }
    }

    pub fn at(mut self, step: DataStep) -> Self {
        self.path.insert(0, step);
        self
    }

    pub fn field(self, field: String) -> Self {
        self.at(DataStep::Field(field))
    }

    pub fn index(self, index: Count) -> Self {
        self.at(DataStep::Index(index))
    }

    pub fn payload(self, tag: String) -> Self {
        self.at(DataStep::Payload(tag))
    }

    fn byte_decoder_arity(&self) -> bool {
        matches!(
            self.operation.as_str(),
            "from-bytes"
                | "from-string"
                | "from-line"
                | "from-lines"
                | "from-json"
                | "from-jsonl"
                | "from-csv"
        ) && self.path.is_empty()
            && matches!(&self.cause, InvalidCause::Arity { expected: CountRule::Exactly(n), got } if n.to_u64() == 0 && got.to_u64() > 0)
    }

    fn intrinsic_description(&self) -> String {
        if self.byte_decoder_arity() {
            return "takes no arguments; it reads the byte channel".into();
        }
        match (self.operation.as_str(), self.path.as_slice(), &self.cause) {
            (
                "map" | "lookup",
                _,
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::Shape(ValueShape::String),
                    found,
                }),
            ) => format!("map key must be a String, got {}", found.describe()),
            (
                "spread",
                _,
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::Shape(shape @ (ValueShape::List | ValueShape::Map)),
                    found,
                }),
            ) => format!(
                "spread requires a {}, got {}",
                if *shape == ValueShape::List {
                    "List"
                } else {
                    "Map"
                },
                found.describe()
            ),
            (
                "arithmetic",
                _,
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::AnyOf(shapes),
                    found,
                }),
            ) if shapes.as_slice() == [ValueShape::Int, ValueShape::Float] => format!(
                "expected Int or Float in arithmetic, got {}",
                found.describe()
            ),
            (
                "nth",
                [DataStep::Index(index)],
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::Shape(ValueShape::Int),
                    found,
                }),
            ) if index.to_u64() == 0 => format!(
                "list index must be a non-negative Int, got {}",
                found.describe()
            ),
            (
                "nth",
                [DataStep::Index(index)],
                InvalidCause::Range {
                    value,
                    minimum,
                    maximum,
                },
            ) if index.to_u64() == 0 && nonnegative_index_range(*minimum, *maximum) => {
                format!(
                    "list index must be a non-negative Int, got {}",
                    number_description(*value)
                )
            }
            (
                "round",
                [DataStep::Index(index)],
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::Shape(ValueShape::Int),
                    found,
                }),
            ) if index.to_u64() == 1 => format!("places must be an Int, got {}", found.describe()),
            (
                "round",
                [DataStep::Index(index)],
                InvalidCause::Range {
                    minimum: Number::Int(0),
                    maximum: Number::Int(maximum),
                    value: Number::Int(value),
                },
            ) if index.to_u64() == 1 => {
                format!("places must be between 0 and {maximum}, got {value}")
            }
            ("run", [], InvalidCause::NonData { .. }) => {
                format!("a run can return only data: {}", self.cause.describe())
            }
            (
                _,
                [],
                InvalidCause::Codec(CodecFailure::MatchCount {
                    kind,
                    pattern,
                    matches,
                }),
            ) => match (self.operation.as_str(), *kind, matches.to_u64()) {
                ("re-replace", LiteralOrRegex::Regex, 0) => {
                    format!("pattern {pattern:?} not found in input")
                }
                ("re-replace", LiteralOrRegex::Regex, n) if n > 1 => format!(
                    "pattern {pattern:?} matches {}; must match exactly once",
                    plural(n, "time")
                ),
                ("string-replace", LiteralOrRegex::Literal, 0) => {
                    format!("'from' {pattern:?} not found in input")
                }
                ("string-replace", LiteralOrRegex::Literal, n) if n > 1 => format!(
                    "'from' {pattern:?} matches {}; must match exactly once",
                    plural(n, "time")
                ),
                ("re-find-match", LiteralOrRegex::Regex, 0) => {
                    format!("no match for pattern {pattern:?}")
                }
                _ => self.cause.describe(),
            },
            _ => self.cause.describe(),
        }
    }

    fn shape_advice(&self, shape: &ShapeFailure) -> Option<String> {
        let advice = match (
            self.operation.as_str(),
            self.path.as_slice(),
            &shape.expected,
        ) {
            ("map" | "lookup", _, Expected::Shape(ValueShape::String)) => "use str to convert",
            ("spread", _, Expected::Shape(ValueShape::List)) => "spread (...) expands a list",
            ("spread", _, Expected::Shape(ValueShape::Map)) => {
                "spread (...) in a map expands key-value pairs"
            }
            ("pattern", _, Expected::Shape(ValueShape::List)) => "right-hand side must be a list",
            ("pattern", _, Expected::Shape(ValueShape::Map)) => "right-hand side must be a map",
            ("not", _, Expected::Shape(ValueShape::Bool)) => "use a comparison or explicit Bool",
            ("arithmetic", _, Expected::AnyOf(shapes))
                if shapes.as_slice() == [ValueShape::Int, ValueShape::Float] =>
            {
                "use int or float to convert"
            }
            (_, _, Expected::Shape(ValueShape::Bytes)) => {
                "a list of numbers is `ints-to-bytes`; a Bytes value comes from `from-bytes`"
            }
            (_, _, Expected::Shape(ValueShape::Handle)) => "use spawn to create a handle",
            (operation @ ("spawn" | "watch"), _, Expected::Shape(ValueShape::Block)) => {
                return Some(format!(
                    "{operation} requires a block: {operation} {{ ... }}"
                ));
            }
            ("nth", [DataStep::Index(index)], Expected::Shape(ValueShape::Int))
                if index.to_u64() == 0 =>
            {
                "list indices are zero-based integers"
            }
            ("ints-to-bytes", [DataStep::Index(_)], Expected::Shape(ValueShape::Int)) => {
                "bytes must be Int values in range 0..255"
            }
            ("round" | "floor" | "ceil" | "trunc", [], Expected::Shape(ValueShape::Float)) => {
                "e.g. round 3.7 0"
            }
            ("round", [DataStep::Index(index)], Expected::Shape(ValueShape::Int))
                if index.to_u64() == 1 =>
            {
                "e.g. round 3.14159 2"
            }
            ("int", [], Expected::AnyOf(shapes))
                if shapes.as_slice()
                    == [ValueShape::String, ValueShape::Int, ValueShape::Float] =>
            {
                "e.g. int '42'"
            }
            ("float", [], Expected::AnyOf(shapes))
                if shapes.as_slice()
                    == [ValueShape::String, ValueShape::Int, ValueShape::Float] =>
            {
                "e.g. float '3.14'"
            }
            ("fail", [], Expected::Shape(ValueShape::String)) => {
                "use `raise $e` to re-raise an error record"
            }
            _ => return None,
        };
        Some(advice.into())
    }

    fn match_count_advice(&self, kind: LiteralOrRegex, matches: Count) -> Option<String> {
        let advice = match (self.operation.as_str(), kind, matches.to_u64()) {
            ("re-replace", LiteralOrRegex::Regex, 0) => {
                "is the file already updated, or did the pattern get whitespace-mangled?"
            }
            ("re-replace", LiteralOrRegex::Regex, n) if n > 1 => {
                "widen the pattern with surrounding context to disambiguate, or use re-replace-all to replace every match"
            }
            ("string-replace", LiteralOrRegex::Literal, 0) => {
                "did the pattern get whitespace-mangled?"
            }
            ("string-replace", LiteralOrRegex::Literal, n) if n > 1 => {
                "widen the pattern with surrounding context to disambiguate"
            }
            _ => return None,
        };
        Some(advice.into())
    }

    pub(crate) fn advice(&self) -> Vec<String> {
        if let InvalidCause::Argv { refused, .. } = &self.cause {
            return vec![refused.remedy(&self.operation)];
        }
        if self.byte_decoder_arity() {
            let encoder = if self.operation == "from-bytes" {
                "to-bytes $bytes"
            } else {
                "to-string $text"
            };
            return vec![format!(
                "to decode a value in hand, pipe it through the matching encoder: `{encoder} | {}`",
                self.operation
            )];
        }
        let advice = match (&*self.operation, self.path.as_slice(), &self.cause) {
            (
                "glob",
                [],
                InvalidCause::Path(PathFailure::Glob {
                    cause: GlobFailure::HiddenOnly(_),
                    ..
                }),
            ) => Some("name each file literally, or filter `list-dir`".into()),
            (
                "glob",
                [],
                InvalidCause::Path(PathFailure::Glob {
                    cause: GlobFailure::Syntax { component, .. },
                    ..
                }),
            ) if opens_a_group(component) => Some(
                "a `{…}` or `[…]` group matches within one name: write `{a,b}/x`, not `{a/x,b/x}`"
                    .into(),
            ),
            ("spawn", [], InvalidCause::TitleRequired) => Some("spawn \"what it does\" { … }".into()),
            ("spawn" | "detach", [], InvalidCause::Empty | InvalidCause::Multiline(_)) => {
                Some("say what the work is in a few words, on one line: \"build the docs\"".into())
            }
            ("run", [], InvalidCause::NonData { leaf, nested }) => Some(
                match (*leaf, *nested) {
                    (OpaqueKind::Handle, false) => "did you mean to keep it? bind it (`let h = spawn \"title\" { … }`) and `await $h` when you need its value",
                    (OpaqueKind::Block, false) => "did you mean to run it? force it with `!{ … }`, or pass it its arguments",
                    (OpaqueKind::Handle, true) => "bind the handle with `let h = …`, and return only data",
                    (OpaqueKind::Block, true) => "return only data: force a block with `!{ … }`, or bind it with `let`",
                }
                .into(),
            ),
            (_, _, InvalidCause::Shape(shape)) => self.shape_advice(shape),
            (
                "nth",
                [DataStep::Index(index)],
                InvalidCause::Range {
                    minimum, maximum, ..
                },
            ) if index.to_u64() == 0 && nonnegative_index_range(*minimum, *maximum) => {
                Some("list indices are zero-based integers".into())
            }
            (
                "ints-to-bytes",
                [DataStep::Index(_)],
                InvalidCause::Range {
                    minimum: Number::Int(0),
                    maximum: Number::Int(255),
                    ..
                },
            ) => Some("bytes must be Int values in range 0..255".into()),
            (
                "round",
                [DataStep::Index(index)],
                InvalidCause::Range {
                    minimum: Number::Int(0),
                    maximum: Number::Int(308),
                    ..
                },
            ) if index.to_u64() == 1 => {
                Some("0 rounds to a whole number, 2 to hundredths".into())
            }
            ("int", [], InvalidCause::NonIntegral(_)) => {
                Some("convert with floor, ceil or trunc, which return an Int".into())
            }
            (
                "int",
                [],
                InvalidCause::Number {
                    target: IntOrFloat::Int,
                    why: NumberFault::Syntax | NumberFault::OutOfRange,
                    ..
                },
            ) => Some("expected a whole-number string, e.g. int '42'".into()),
            (
                "float",
                [],
                InvalidCause::Number {
                    target: IntOrFloat::Float,
                    why: NumberFault::Syntax,
                    ..
                },
            ) => Some("expected a numeric string, e.g. float '3.14'".into()),
            (
                "fail",
                [],
                InvalidCause::Arity {
                    expected: CountRule::Exactly(n),
                    got,
                },
            ) if n.to_u64() == 1 && got.to_u64() == 0 => {
                Some("use `raise $e` to re-raise an error record".into())
            }
            (_, _, InvalidCause::Codec(CodecFailure::Utf8 { subject, .. })) => match subject {
                Utf8Subject::CapturedOutput => {
                    Some("to keep it as bytes, pipe it: `… | from-bytes`".into())
                }
                Utf8Subject::Input if self.operation == "fold-lines" => {
                    Some("from-lines decodes lossily".into())
                }
                Utf8Subject::Input if self.operation == "bytes-to-string" => {
                    Some("`str $bytes` replaces invalid UTF-8 with \u{fffd}".into())
                }
                Utf8Subject::Input => Some("use from-bytes to keep raw bytes".into()),
                Utf8Subject::Path(_) => None,
            },
            (_, [], InvalidCause::Codec(CodecFailure::MatchCount { kind, matches, .. })) => {
                self.match_count_advice(*kind, *matches)
            }
            _ => None,
        };
        advice.map_or_else(|| self.cause.advice(), |advice| vec![advice])
    }
}

impl InvalidCause {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Admission(cause) => cause
                .advice()
                .map(|advice| advice.text().to_owned())
                .into_iter()
                .collect(),
            Self::ZeroStatus => vec!["to succeed, use `return`".into()],
            Self::SharedOutput(_) => vec![
                "to send standard error there too, write `2>&1` in place of its own redirect"
                    .into(),
            ],
            Self::EchoUnit => vec![RefusedArg::Unit.remedy("echo")],
            Self::Decode(decode) => match decode.cause.as_ref() {
                DecodeCause::Host(host) => host.advice().to_vec(),
                _ => Vec::new(),
            },
            Self::Grant(cause) => cause.advice(),
            Self::Codec(cause) => cause.advice(),
            _ => Vec::new(),
        }
    }
}

impl GrantFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::UnknownVocabulary {
                vocabulary, tag, ..
            } => vocabulary.miss(tag).into_iter().collect(),
            Self::BareNameRequired(_) => vec!["for a path write `` `absolute /path `` or `` `cwd relative/path ``; for a directory of programs, `` `dir `absolute /path ``".into()],
            Self::ProgramIsDirectory(Target::File(place)) if place.anchor == Anchor::Absolute && place.payload == "/" => vec![
                "To run every program leave `exec` out; for every program beneath a directory write `dir` before the place.".into()
            ],
            Self::ProgramIsDirectory(Target::File(place)) => vec![format!(
                "did you mean {}?", code(&Target::Dir(place.clone()).to_string())
            )],
            Self::Unwalkable { .. } => vec![
                "A grant is resolved when it loads, so every name it passes through must be one ral can follow: is a link in a loop, or a path component not a directory?".into()
            ],
            Self::GitPointer { cause, .. } => vec![match cause {
                GitPointerFailure::Unclaimed(_) => format!(
                    "A linked worktree's git directory holds a `gitdir` file naming this very .git file, and a repository split off with `--separate-git-dir` holds `core.worktree` in its config; neither names this tree.  Was the worktree moved?  `git worktree repair` rewrites both ends.  If the pointer is hand-written, name the git directory explicitly in the policy instead of {}.", code("`gitdir")
                ),
                GitPointerFailure::NoGitdirLine => format!(
                    "A worktree's or submodule's `.git` file holds one line, `gitdir: <path>`.  Is this file something else?  If the tree is not a repository, drop {} from the policy or replace it with an explicit path.", code("`gitdir")
                ),
                GitPointerFailure::Unreadable(_) => format!("The freeze reads the pointer as the user launching the session.  Check the file's permissions, or replace {} in the policy with an explicit path.", code("`gitdir")),
            }],
            Self::AbsolutePath { raw, cause } => {
                let abs = |rest: &str| code(&format!("`absolute {rest}"));
                let hint = match cause {
                    AbsolutePathRefusal::Malformed => return Vec::new(),
                    AbsolutePathRefusal::MixedHead => {
                        format!("write {} or {}", abs("'\\\\server\\share\\x'"), abs("/x"))
                    }
                    AbsolutePathRefusal::NtObject => {
                        format!("no grant can name one; write {}", abs("'C:\\x'"))
                    }
                    AbsolutePathRefusal::Driveless => format!("write {}", abs("'C:\\x'")),
                    AbsolutePathRefusal::DriveRelative => format!("write {}", abs("'C:\\…'")),
                    AbsolutePathRefusal::ForeignOrRelative => format!(
                        "{} needs an absolute path; for a path under the working directory write {}",
                        code("`absolute"),
                        code(&format!("`cwd {}", quote_word(raw)))
                    ),
                };
                vec![hint]
            }
            Self::RootExclusion(_) => vec![
                "To withhold every path, grant none: leave the fs `read` and `write` lists empty."
                    .into(),
            ],
            _ => Vec::new(),
        }
    }
}

impl CodecFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::CsvKeys { .. } => vec!["CSV cannot leave a field out: give every row every key, as `union $blank $row` does where `$blank` maps each column to ''".into()],
            _ => Vec::new(),
        }
    }
}

// Authored places and targets retain the grant value's flattened tags.
impl crate::data::datum::Datum for Anchor {
    fn encode(self) -> crate::data::FOValue {
        crate::data::datum::tag(&self.tag(), None)
    }

    fn decode(value: &crate::data::FOValue) -> Result<Self, DecodeFailure> {
        let offered = Self::all()
            .map(|anchor| anchor.tag().into_owned())
            .collect::<Vec<_>>();
        let Some((tag, payload)) = crate::data::datum::untag(value) else {
            return Err(DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
                expected: Expected::Tags(offered),
                found: Found::of(value),
            })));
        };
        let anchor = Self::of_tag(tag).ok_or_else(|| {
            DecodeFailure::new(DecodeCause::UnknownTag(UnknownTag {
                tag: tag.into(),
                offered,
            }))
        })?;
        if let Some(payload) = payload {
            return Err(DecodeFailure::new(DecodeCause::UnexpectedPayload(
                UnexpectedPayload {
                    tag: tag.into(),
                    found: Found::of(payload),
                },
            )));
        }
        Ok(anchor)
    }
}

impl crate::data::datum::Datum for Place {
    fn encode(self) -> crate::data::FOValue {
        crate::data::datum::tag(&self.anchor.tag(), Some(self.payload.encode()))
    }

    fn decode(value: &crate::data::FOValue) -> Result<Self, DecodeFailure> {
        let offered = Anchor::all()
            .map(|anchor| anchor.tag().into_owned())
            .collect::<Vec<_>>();
        let Some((tag, payload)) = crate::data::datum::untag(value) else {
            return Err(DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
                expected: Expected::Tags(offered),
                found: Found::of(value),
            })));
        };
        let anchor = Anchor::of_tag(tag).ok_or_else(|| {
            DecodeFailure::new(DecodeCause::UnknownTag(UnknownTag {
                tag: tag.into(),
                offered,
            }))
        })?;
        let payload = String::decode(payload.unwrap_or(&crate::data::FOValue::Unit))
            .map_err(|cause| cause.payload(tag))?;
        Ok(Self { anchor, payload })
    }
}

impl crate::data::datum::Datum for Target {
    fn encode(self) -> crate::data::FOValue {
        match self {
            Self::Name(name) => crate::data::datum::tag("name", Some(name.encode())),
            Self::File(place) => place.encode(),
            Self::Dir(place) => crate::data::datum::tag("dir", Some(place.encode())),
            Self::Select(selector) => crate::data::datum::tag("dir", Some(selector.encode())),
        }
    }

    fn decode(value: &crate::data::FOValue) -> Result<Self, DecodeFailure> {
        let offered = std::iter::once("name".to_owned())
            .chain(Anchor::all().map(|anchor| anchor.tag().into_owned()))
            .chain(std::iter::once("dir".to_owned()))
            .collect::<Vec<_>>();
        let Some((tag, payload)) = crate::data::datum::untag(value) else {
            return Err(DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
                expected: Expected::Tags(offered),
                found: Found::of(value),
            })));
        };
        match tag {
            "name" => String::decode(payload.unwrap_or(&crate::data::FOValue::Unit))
                .map(Self::Name)
                .map_err(|cause| cause.payload(tag)),
            "dir" => {
                let payload = payload.unwrap_or(&crate::data::FOValue::Unit);
                let selects = crate::data::datum::untag(payload)
                    .is_some_and(|(inner, _)| inner.parse::<Selector>().is_ok());
                if selects {
                    Selector::decode(payload).map(Self::Select)
                } else {
                    Place::decode(payload).map(Self::Dir)
                }
                .map_err(|cause| cause.payload(tag))
            }
            tag if Anchor::of_tag(tag).is_some() => Place::decode(value).map(Self::File),
            _ => Err(DecodeFailure::new(DecodeCause::UnknownTag(UnknownTag {
                tag: tag.into(),
                offered,
            }))),
        }
    }
}

impl crate::data::datum::Datum for Selector {
    fn encode(self) -> crate::data::FOValue {
        crate::data::datum::tag(self.name(), None)
    }

    fn decode(value: &crate::data::FOValue) -> Result<Self, DecodeFailure> {
        let offered = Self::names().map(str::to_owned).collect::<Vec<_>>();
        let Some((tag, payload)) = crate::data::datum::untag(value) else {
            return Err(DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
                expected: Expected::Tags(offered),
                found: Found::of(value),
            })));
        };
        let selector = tag.parse().map_err(|_| {
            DecodeFailure::new(DecodeCause::UnknownTag(UnknownTag {
                tag: tag.into(),
                offered,
            }))
        })?;
        if let Some(payload) = payload {
            return Err(DecodeFailure::new(DecodeCause::UnexpectedPayload(
                UnexpectedPayload {
                    tag: tag.into(),
                    found: Found::of(payload),
                },
            )));
        }
        Ok(selector)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum;

    fn assert_grant_projection(failure: &GrantFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.describe(), description);
        assert_eq!(failure.advice(), advice);
        let decoded = GrantFailure::decode(&failure.clone().encode()).unwrap();
        assert_eq!(&decoded, failure);
        assert_eq!(decoded.describe(), description);
        assert_eq!(decoded.advice(), advice);
        let invalid = InvalidFailure::new("grant".into(), InvalidCause::Grant(decoded));
        assert_eq!(invalid.advice(), advice);
    }

    #[test]
    fn grant_runtime_sigils_strip_windows_separators_on_every_host() {
        for (suffix, rest) in [("", "."), (r"\x", "x"), ("/x", "x")] {
            assert_grant_projection(
                &GrantFailure::RuntimeSigil(RuntimeSigilFailure::Tilde(suffix.into())),
                &format!(
                    "'~' is not expanded in a grant; for a path under the home directory write `` `home {rest} ``"
                ),
                &[],
            );
            assert_grant_projection(
                &GrantFailure::RuntimeSigil(RuntimeSigilFailure::Xdg {
                    kind: XdgKind::Config,
                    suffix: suffix.into(),
                }),
                &format!(
                    "`` `xdg:config `` is not expanded in a grant; write `` `xdg-config {rest} ``"
                ),
                &[],
            );
        }
        assert_grant_projection(
            &GrantFailure::RuntimeSigil(RuntimeSigilFailure::UnknownXdg("xdg:nope".into())),
            "unknown xdg token 'xdg:nope'; the places are `` `xdg-config ``, `` `xdg-data ``, `` `xdg-cache ``, `` `xdg-state ``, `` `xdg-bin ``. Did you mean one of those?",
            &[],
        );
        assert_grant_projection(
            &GrantFailure::EmptyPathSelector,
            "`` `path `` expands to zero absolute directories; PATH is empty, unset, or contains only relative entries",
            &[],
        );
    }

    #[test]
    fn invalid_unknown_field_suggests_only_a_unique_nearest_offered_name() {
        for (field, offered, suggestion) in [
            ("alow", vec!["allow", "deny"], Some("allow")),
            ("alow", vec!["allow", "slow"], None),
            ("alow", vec!["allow", "allows"], Some("allow")),
            ("qqqqq", vec!["allow", "deny"], None),
            ("alow", vec!["allow", "allow"], Some("allow")),
            ("alow", vec![], None),
        ] {
            let failure = InvalidCause::UnknownField(UnknownField {
                field: field.into(),
                offered: offered.iter().map(|name| (*name).into()).collect(),
            });
            let expected = format!(
                "unknown field {field:?}; offered: {}{}",
                offered.join(", "),
                suggestion.map_or_else(String::new, |name| format!(" (did you mean '{name}'?)"))
            );
            assert_eq!(failure.describe(), expected);
            assert_eq!(failure.advice(), [] as [String; 0]);
            let decoded = InvalidCause::decode(&failure.clone().encode()).unwrap();
            assert_eq!(decoded, failure);
            assert_eq!(decoded.describe(), expected);
        }
    }

    #[test]
    fn argv_and_echo_unit_causes_round_trip_with_their_wording_and_advice() {
        let failure = InvalidFailure::new(
            "arbitrary-program".into(),
            InvalidCause::Argv {
                found: Found::List,
                refused: RefusedArg::List,
            },
        )
        .index(3usize.into());
        assert_eq!(
            failure.advice(),
            [RefusedArg::List.remedy("arbitrary-program")]
        );
        assert_eq!(
            failure.describe(),
            "cannot pass a list as argument at index 3 to `arbitrary-program`"
        );
        let decoded = InvalidFailure::decode(&failure.clone().encode()).unwrap();
        assert_eq!(decoded, failure);
        assert_eq!(decoded.describe(), failure.describe());
        assert_eq!(decoded.advice(), failure.advice());
        let plain = InvalidFailure {
            path: vec![],
            ..failure
        };
        assert_eq!(
            plain.describe(),
            "arbitrary-program: cannot pass a list as an argument"
        );
        assert_eq!(
            plain.advice(),
            [RefusedArg::List.remedy("arbitrary-program")]
        );

        let echo = InvalidFailure::new("echo".into(), InvalidCause::EchoUnit).index(1usize.into());
        assert_eq!(echo.describe(), "echo: element 1: cannot print Unit");
        assert_eq!(echo.advice(), [RefusedArg::Unit.remedy("echo")]);
        let decoded = InvalidFailure::decode(&echo.clone().encode()).unwrap();
        assert_eq!(decoded, echo);
        assert_eq!(decoded.describe(), echo.describe());
        assert_eq!(decoded.advice(), echo.advice());
    }

    #[test]
    fn generic_range_and_half_open_range_descriptions_cover_one_sided_bounds() {
        for (range, expected) in [
            (
                InvalidCause::Range {
                    value: Number::Int(0),
                    minimum: Number::Int(1),
                    maximum: Number::Int(i64::MAX),
                },
                "must be at least 1, got 0",
            ),
            (
                InvalidCause::Range {
                    value: Number::Int(-1),
                    minimum: Number::Int(0),
                    maximum: Number::Int(i64::MAX),
                },
                "must be at least 0, got -1",
            ),
            (
                InvalidCause::Range {
                    value: Number::Int(11),
                    minimum: Number::Int(i64::MIN),
                    maximum: Number::Int(10),
                },
                "must be at most 10, got 11",
            ),
            (
                InvalidCause::Range {
                    value: Number::Int(256),
                    minimum: Number::Int(0),
                    maximum: Number::Int(255),
                },
                "256 is outside 0..=255",
            ),
        ] {
            assert_eq!(range.describe(), expected);
        }
        for (start, end) in [(2u64, 1u64), (5u64, 5u64)] {
            let range = InvalidCause::HalfOpenRange {
                start: start.into(),
                end: end.into(),
            };
            assert_eq!(
                range.describe(),
                format!(
                    "end must be greater than start (the range [start, end) is half-open), got start={start}, end={end}"
                )
            );
        }
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    use crate::data::datum::Datum;

    fn projection(failure: &InvalidFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.describe(), description);
        assert_eq!(failure.advice(), advice);
        let decoded = InvalidFailure::decode(&failure.clone().encode()).unwrap();
        assert_eq!(&decoded, failure);
        assert_eq!(decoded.describe(), description);
        assert_eq!(decoded.advice(), advice);
    }

    fn shape(operation: &str, expected: Expected, path: Vec<DataStep>) -> InvalidFailure {
        InvalidFailure {
            operation: operation.into(),
            path,
            cause: InvalidCause::Shape(ShapeFailure {
                expected,
                found: Found::Unit,
            }),
        }
    }

    #[test]
    fn indexed_numeric_remedies_do_not_leak_to_other_paths_or_ranges() {
        for (operation, index, description, advice) in [
            (
                "nth",
                0,
                "nth: element 0: list index must be a non-negative Int, got ()",
                "list indices are zero-based integers",
            ),
            (
                "round",
                1,
                "round: element 1: places must be an Int, got ()",
                "e.g. round 3.14159 2",
            ),
            (
                "ints-to-bytes",
                7,
                "ints-to-bytes: element 7: expected an integer, got ()",
                "bytes must be Int values in range 0..255",
            ),
        ] {
            projection(
                &shape(
                    operation,
                    Expected::Shape(ValueShape::Int),
                    vec![DataStep::Index(Count::from_u64(index))],
                ),
                description,
                &[advice],
            );
            assert_eq!(
                shape(operation, Expected::Shape(ValueShape::Int), vec![]).advice(),
                [] as [String; 0]
            );
            assert_eq!(
                shape(
                    operation,
                    Expected::Shape(ValueShape::Int),
                    vec![DataStep::Field("x".into())]
                )
                .advice(),
                [] as [String; 0]
            );
        }
        assert_eq!(
            shape(
                "nth",
                Expected::Shape(ValueShape::Int),
                vec![DataStep::Index(Count::from_u64(1))]
            )
            .advice(),
            [] as [String; 0]
        );
        assert_eq!(
            shape(
                "round",
                Expected::Shape(ValueShape::Int),
                vec![DataStep::Index(Count::from_u64(0))]
            )
            .advice(),
            [] as [String; 0]
        );
        for (operation, index, maximum, value, description, advice) in [
            (
                "nth",
                0,
                i64::MAX,
                -1,
                "nth: element 0: list index must be a non-negative Int, got -1",
                "list indices are zero-based integers",
            ),
            (
                "round",
                1,
                308,
                309,
                "round: element 1: places must be between 0 and 308, got 309",
                "0 rounds to a whole number, 2 to hundredths",
            ),
            (
                "ints-to-bytes",
                7,
                255,
                256,
                "ints-to-bytes: element 7: 256 is outside 0..=255",
                "bytes must be Int values in range 0..255",
            ),
        ] {
            let failure = InvalidFailure::new(
                operation.into(),
                InvalidCause::Range {
                    minimum: Number::Int(0),
                    maximum: Number::Int(maximum),
                    value: Number::Int(value),
                },
            )
            .index(Count::from_u64(index));
            projection(&failure, description, &[advice]);
            let mut unrelated = failure.clone();
            unrelated.operation = "other".into();
            assert_eq!(unrelated.advice(), [] as [String; 0]);
            let mut wrong_path = failure;
            wrong_path.path = vec![DataStep::Field("x".into())];
            assert_eq!(wrong_path.advice(), [] as [String; 0]);
        }
        let custom = InvalidFailure::new(
            "round".into(),
            InvalidCause::Range {
                minimum: Number::Int(0),
                maximum: Number::Int(17),
                value: Number::Int(18),
            },
        )
        .index(Count::from_u64(1));
        projection(
            &custom,
            "round: element 1: places must be between 0 and 17, got 18",
            &[],
        );
    }

    #[test]
    fn utf8_subject_advice_covers_input_and_captured_output_without_path_assumptions() {
        for (subject, expected) in [
            (
                Utf8Subject::Input,
                &["use from-bytes to keep raw bytes"][..],
            ),
            (
                Utf8Subject::CapturedOutput,
                &["to keep it as bytes, pipe it: `… | from-bytes`"][..],
            ),
            (Utf8Subject::Path("file.bin".into()), &[][..]),
        ] {
            let failure = InvalidFailure::new(
                "other".into(),
                InvalidCause::Codec(CodecFailure::Utf8 {
                    subject,
                    cause: Utf8Failure {
                        valid_up_to: 0usize.into(),
                        error_len: None,
                    },
                }),
            );
            projection(&failure, &failure.describe(), expected);
        }
    }

    #[test]
    fn decode_host_cause_propagates_advice_through_invalid_failure() {
        use super::super::host::TestCause;

        let advised = InvalidFailure::new(
            "ask".into(),
            InvalidCause::Decode(
                DecodeFailure::new(DecodeCause::host(&TestCause::Advised {
                    message: "bad spelling".into(),
                    advice: vec!["first hint".into(), "second hint".into()],
                }))
                .field("target"),
            ),
        );
        projection(
            &advised,
            "ask: field \"target\": bad spelling",
            &["first hint", "second hint"],
        );

        let plain = InvalidFailure::new(
            "ask".into(),
            InvalidCause::Decode(DecodeFailure::new(DecodeCause::host(&TestCause::Plain(
                "bare refusal".into(),
            )))),
        );
        projection(&plain, "ask: bare refusal", &[]);
    }
}
