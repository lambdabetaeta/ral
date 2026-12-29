//! Portable invalid failure facts.

use super::decode::{DecodeCause, DecodeFailure, JsonShape};
use super::io::{IoCause, IoLeaf, PathIoLeaf};
use super::shared::{
    ActualValue, Count, CountRule, Expected, IntOrFloat, JsonSyntaxFailure, Located, NumberFault,
    Projection, RegexFailure, Utf8Failure, ValueShape, counted, quoted, write_path,
};
use crate::authority::grant::freeze::{PathBase, Selector, WrittenPath};
use crate::authority::grant::value::Target;
use crate::data::datum::Datum;
use crate::data::{Finite, NotData};
use crate::path::{
    AbsolutePathRefusal, PathRules, RelativeSubpathRefusal, XdgKind, relative_suffix,
};
use crate::syntax::quote::quote_word;
use crate::text::{code, indefinite, near_names, plural};
use crate::ty::{Head, RefusedArg, TAG_PREFIX};
use std::fmt;
use strum::VariantArray;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct InvalidFailure {
    pub operation: String,
    #[datum("located")]
    pub detail: Located<InvalidCause>,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum InvalidCause {
    #[error("expected {}{}, got {got}", if let CountRule::Exactly(_) = expected { "exactly " } else { "" }, counted(*.expected, "argument"))]
    Arity { expected: CountRule, got: Count },
    #[error("{}", out_of_range(*.value, *.minimum, *.maximum))]
    Range {
        value: i64,
        minimum: i64,
        maximum: i64,
    },
    #[error("{start}..{end} holds {} integers, over the limit of {limit}", .end.abs_diff(*.start))]
    RangeTooLong { start: i64, end: i64, limit: Count },
    #[error(
        "end must be greater than start (the range [start, end) is half-open), got start={start}, end={end}"
    )]
    HalfOpenRange { start: Count, end: Count },
    #[error("{0}")]
    NonData(NotData),
    #[error("a title is required")]
    TitleRequired,
    #[error("must not be empty")]
    Empty,
    #[error("expected one line, got {0} lines")]
    Multiline(Count),
    #[error("{}", unreadable_number(.text, *.target, *.why))]
    Number {
        text: String,
        target: IntOrFloat,
        why: NumberFault,
    },
    #[error("{0} is not integral")]
    NonIntegral(Finite),
    #[error("{0} is outside the integer range")]
    IntegerRange(Finite),
    #[error("a path must not be empty")]
    EmptyPath,
    /// Standard error's target, the file standard output already writes.
    #[error(
        "standard output is already redirected to {0:?}, or to a name that some filesystem takes for it"
    )]
    SharedOutput(String),
    #[error("cannot print Unit")]
    EchoUnit,
    /// A word `apt install` does not take.
    #[error(
        "{0:?} is not a package name; only a plain name is taken, with no version, path, option or pattern"
    )]
    PackageName(String),
    #[error("cannot pass {found} as an argument")]
    Argv {
        found: ActualValue,
        refused: RefusedArg,
    },
    #[error("{0}")]
    Admission(AdmissionFailure),
    #[error("{0}")]
    Decode(DecodeCause),
    #[error("{0}")]
    Path(PathFailure),
    #[error("{0}")]
    Grant(GrantFailure),
    #[error("{0}")]
    Codec(CodecFailure),
}

impl From<DecodeCause> for InvalidCause {
    fn from(cause: DecodeCause) -> Self {
        Self::Decode(cause)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{}", unadmitted(.pointer, .cause))]
pub struct AdmissionFailure {
    pub pointer: String,
    pub cause: DecodeCause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum Vocabulary {
    #[datum("place")]
    WrittenPath,
    ExecTarget,
    DirTarget,
    Net,
    Gpu,
    Editor,
    Shell,
    Setting,
    PluginAdds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum HomeClassification {
    Relative,
    Absolute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum MissingGrantBase {
    #[error(
        "HOME is unset, so `` `home `` and `` `xdg-* `` places in the policy can't be resolved.  Set HOME in the environment, or replace the home-relative places in the policy with `` `absolute `` paths."
    )]
    Home,
    #[error(
        "this session has no scratch directory, so `` `scratch `` places in the policy can't be resolved.  Replace them with `` `absolute `` paths."
    )]
    Scratch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum WorldRelation {
    #[error("the filesystem root")]
    Root,
    #[error("the home directory itself")]
    Home,
    #[error("an ancestor of the home directory")]
    AncestorOfHome,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RuntimeSigilFailure {
    #[error("'~' is not expanded in a grant; for a path under the home directory write {}", beneath(PathBase::Home, .0))]
    Tilde(String),
    #[error("{} is not expanded in a grant; write {}", code(&format!("`xdg:{}", <&str>::from(*.kind))), beneath(PathBase::Xdg(*.kind), .suffix))]
    Xdg { kind: XdgKind, suffix: String },
    #[error(
        "unknown xdg token '{}'; the places are {}. Did you mean one of those?",
        .0, xdg_places()
    )]
    UnknownXdg(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum GitPointerFailure {
    NoGitdirLine,
    Unclaimed(String),
    ByLink {
        target: String,
        /// The first link on the path that `target` has for the tree.
        link: String,
    },
    Unreadable(Box<IoCause>),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PathFailure {
    #[error("{0} is not UTF-8")]
    NotUnicode(String),
    #[error("{path} cannot be a working directory: it is not an absolute path{}", match .rules { PathRules::Posix => "", PathRules::Windows => " on a drive or a share" })]
    NotWorkingDirectory {
        /// Escaped native spelling, including quotes.
        path: String,
        rules: PathRules,
    },
    /// Escaped native spelling, including quotes.
    #[error("cannot resolve {0}: the process has no working directory")]
    NoProcessCwd(String),
    #[error("{}: {cause}", code(&quote_word(.pattern)))]
    Glob { pattern: String, cause: GlobFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum GlobFailure {
    #[error("'..' climbs only before the first wildcard")]
    ParentAfterWildcard,
    #[error("{} is not a valid pattern: {detail}", code(&quote_word(.component)))]
    Syntax { component: String, detail: String },
    /// A path that exists, and that the pattern spells but does not match.
    #[error("the path {} exists, but read as a pattern it does not match itself", code(&quote_word(.0)))]
    PassesOver(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum GrantFailure {
    #[error("{}", unknown_word(*.vocabulary, .tag, .offered))]
    UnknownVocabulary {
        vocabulary: Vocabulary,
        tag: String,
        offered: Vec<String>,
    },
    #[error("`` `name `` takes a bare command name, not {}", quote_word(.0))]
    BareNameRequired(String),
    #[error("{}, so as a run target it names a binary that cannot exist", directory(.0))]
    ProgramIsDirectory(Target),
    #[error("'{}' is the filesystem root, and excluding the root excludes every path", .0.payload)]
    RootExclusion(WrittenPath),
    #[error("`` `any `` holds every file and every program, so `deny` does not take it")]
    AnyExcluded,
    #[error(
        "'{0}' is one of the variables that every grant gives, since ral and most programs need it, so `deny` does not take it"
    )]
    CommonDenied(String),
    #[error("ral cannot resolve '{}', which the grant names: {cause}", .path.payload)]
    Unwalkable {
        #[datum("place")]
        path: WrittenPath,
        cause: Box<IoCause>,
    },
    #[error("{}", git_pointer(.path, .cause))]
    GitPointer {
        path: String,
        cause: GitPointerFailure,
    },
    #[error("{}", outside_home(*.base, .written, .resolved, .home, .xdg.as_deref(), *.classification))]
    OutsideHome {
        #[datum("anchor")]
        base: PathBase,
        written: String,
        resolved: String,
        home: String,
        xdg: Option<String>,
        classification: HomeClassification,
    },
    #[datum("relative-anchor")]
    #[error("{} resolves to the relative path '{path}'; its base directory must be absolute. Is HOME or TMPDIR relative?", tag(*.base))]
    RelativeBase {
        #[datum("anchor")]
        base: PathBase,
        path: String,
    },
    #[error("{} {cause}", quote_word(.raw))]
    AbsolutePath {
        raw: String,
        cause: AbsolutePathRefusal,
    },
    #[error("{}", unfit_subpath(*.base, .raw, *.cause))]
    Subpath {
        #[datum("anchor")]
        base: PathBase,
        raw: String,
        cause: RelativeSubpathRefusal,
    },
    #[error("{0}")]
    RuntimeSigil(RuntimeSigilFailure),
    #[datum("missing-anchor")]
    #[error("{0}")]
    MissingBase(MissingGrantBase),
    #[error("{requested} resolves to {relation}, so {} would run and read all of it.", code(&format!("`dir `{}", .selector.name())))]
    WorldSelector {
        selector: Selector,
        requested: String,
        relation: WorldRelation,
    },
    #[error(
        "`` `path `` expands to zero absolute directories; PATH is empty, unset, or contains only relative entries"
    )]
    EmptyPathSelector,
    #[error(
        "the grant reaches '{target}' through '{link}', which a confined program could change. Name the place itself: add {}",
        code(.add)
    )]
    Led {
        link: String,
        target: String,
        add: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Utf8Subject {
    #[error("input is not valid UTF-8")]
    Input,
    #[error("input line {0} is not valid UTF-8")]
    Line(Count),
    #[error("captured output is not valid UTF-8 text")]
    CapturedOutput,
    #[error("'{0}' is not valid UTF-8")]
    Path(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{}", unfit_number(.text, *.cause))]
pub struct CodecJsonNumberFailure {
    pub text: String,
    pub cause: JsonValueNumberCause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum JsonValueNumberCause {
    OutOfI64,
    NonFinite,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum JsonValueFailure {
    #[error("{0}")]
    Syntax(JsonSyntaxFailure),
    #[error("{0}")]
    Number(CodecJsonNumberFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum JsonPointerCause {
    MissingMember(Vec<String>),
    NoElement(Count),
    Scalar(JsonShape),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum LiteralOrRegex {
    Literal,
    Regex,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum CodecFailure {
    #[error("{subject}: {cause}")]
    Utf8 {
        subject: Utf8Subject,
        cause: Utf8Failure,
    },
    #[error("{0}")]
    Json(JsonValueFailure),
    #[error("{}", lost(.at, .token, .cause))]
    JsonPointer {
        at: String,
        token: String,
        cause: JsonPointerCause,
    },
    #[error("input line {line}: {cause}")]
    JsonLine {
        line: Count,
        cause: JsonValueFailure,
    },
    #[error("duplicate header column {0:?}")]
    CsvDuplicateHeader(String),
    #[error("no columns are named, and CSV cannot write a row of no columns")]
    CsvNoColumns,
    #[error("the row at index {row} has no column {column:?}")]
    CsvMissingColumn { row: Count, column: String },
    #[error(
        "the cell `{key}` of the row at index {row} is {found}; a CSV cell is text, a number or a boolean"
    )]
    CsvCell {
        row: Count,
        key: String,
        found: ValueShape,
    },
    #[error("{0}")]
    CsvRead(CsvReadFailure),
    #[error("CSV finalization failed: {0}")]
    CsvFinalize(IoCause),
    #[error("{0}")]
    NotJson(NotData),
    #[error("unclosed quote or trailing escape")]
    PosixSplit,
    #[error("cannot quote a string containing NUL for a POSIX shell")]
    PosixQuoteNul,
    #[error("posix quote unclassified: {0}")]
    PosixQuoteUnclassified(String),
    #[error("{0}")]
    Regex(RegexFailure),
    #[error("{kind} pattern {pattern:?} matches {}", plural(.matches.to_u64(), "time"))]
    MatchCount {
        kind: LiteralOrRegex,
        pattern: String,
        matches: Count,
    },
    #[error("'from' must be non-empty")]
    EmptyReplacementPattern,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("byte: {byte}, line: {line}, record: {record}")]
pub struct CsvPosition {
    pub byte: Count,
    pub line: Count,
    pub record: Count,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum CsvReadFailure {
    #[error("CSV reading failed: {0}")]
    Io(IoCause),
    #[error("CSV field {field} is not valid UTF-8 at byte offset {valid_up_to}{}", .position.as_ref().map_or_else(String::new, |at| format!(" ({at})")))]
    Utf8 {
        position: Option<CsvPosition>,
        field: Count,
        valid_up_to: Count,
    },
    #[error("{}", unequal(.position.as_ref(), *.expected, *.got))]
    UnequalLengths {
        position: Option<CsvPosition>,
        expected: Count,
        got: Count,
    },
    #[error("CSV reading failed: {0}")]
    Unclassified(String),
}

impl fmt::Display for InvalidFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { operation, detail } = self;
        if let ([Projection::Index(index)], InvalidCause::Argv { found, .. }) =
            (detail.path.as_slice(), &detail.cause)
        {
            return write!(
                f,
                "cannot pass {found} as argument at index {index} to `{operation}`"
            );
        }
        write!(f, "{operation}: ")?;
        write_path(&detail.path, f)?;
        f.write_str(&self.intrinsic_description())
    }
}

impl std::error::Error for InvalidFailure {}

fn out_of_range(value: i64, minimum: i64, maximum: i64) -> String {
    match (minimum, maximum) {
        (min, i64::MAX) if min > i64::MIN => {
            format!("must be at least {min}, got {value}")
        }
        (i64::MIN, max) if max < i64::MAX => {
            format!("must be at most {max}, got {value}")
        }
        _ => format!("{value} is outside {minimum}..={maximum}"),
    }
}

fn unreadable_number(text: &str, target: IntOrFloat, why: NumberFault) -> String {
    let text = text.escape_debug();
    match (target, why) {
        (IntOrFloat::Int, NumberFault::Syntax) => format!("'{text}' is not a valid integer"),
        (IntOrFloat::Int, NumberFault::OutOfRange) => {
            format!("integer '{text}' is outside the integer range")
        }
        (IntOrFloat::Float, NumberFault::Syntax) => format!("'{text}' is not a valid number"),
        (_, NumberFault::NonFinite) => format!("'{text}' is not a finite number"),
        (IntOrFloat::Float, NumberFault::OutOfRange) => {
            format!("number '{text}' is outside the Float range")
        }
    }
}

fn unadmitted(pointer: &str, cause: &DecodeCause) -> String {
    let place = if pointer.is_empty() {
        "the value".to_owned()
    } else {
        format!("the value at `{pointer}`")
    };
    match cause {
        DecodeCause::Shape { expected, found } => {
            format!("{place} is {found}, but this script uses it as {expected}")
        }
        DecodeCause::MissingField(name) => {
            format!("{place} has no field {name:?}, which this script reads")
        }
        DecodeCause::UnknownField { field, offered } => {
            let fields = if offered.is_empty() {
                "no fields".into()
            } else {
                format!("exactly the fields {}", quoted(offered))
            };
            format!(
                "{place} has a field {field:?}, but this script uses it as a record with {fields}"
            )
        }
        cause => format!("{place}: {cause}"),
    }
}

impl Vocabulary {
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::WrittenPath => "place",
            Self::ExecTarget => "run target",
            Self::DirTarget => "place or a selector",
            Self::Net => "network",
            Self::Gpu => "GPU",
            Self::Editor | Self::Shell => "verb",
            Self::Setting => "setting",
            Self::PluginAdds => "plugin tag",
        }
    }

    pub(crate) fn miss(self, tag: &str) -> Option<String> {
        const FILES_TAKE: &str =
            "`read` and `write` take places such as `` `absolute `` or `` `cwd ``";
        match self {
            Self::WrittenPath => match tag {
                "name" | "bundled" | "dir" => Some(format!(
                    "`` `{tag} `` belongs in a `run` list; {FILES_TAKE}"
                )),
                _ if tag.parse::<Selector>().is_ok() => Some(format!(
                    "`` `{tag} `` names directories to run programs from, so it belongs in a `run` list \
                     as `` `dir `{tag} ``; {FILES_TAKE}"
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
                "bundled" => Some(
                    "`` `bundled `` names tools, not a directory; write it in the list itself".into(),
                ),
                "dir" => Some("`` `dir `` does not nest; write `` `dir `cwd tools ``".into()),
                _ => None,
            },
            Self::Net
            | Self::Gpu
            | Self::Editor
            | Self::Shell
            | Self::Setting
            | Self::PluginAdds => None,
        }
    }
}

/// `suffix` as a grant writes it under `base`.
fn beneath(base: PathBase, suffix: &str) -> String {
    let suffix = relative_suffix(suffix, PathRules::Windows);
    let rest = if suffix.is_empty() {
        ".".into()
    } else {
        quote_word(suffix)
    };
    code(&format!("`{} {rest}", base.tag()))
}

fn xdg_places() -> String {
    let places = XdgKind::VARIANTS
        .iter()
        .map(|&kind| tag(PathBase::Xdg(kind)));
    places.collect::<Vec<_>>().join(", ")
}

fn tag(base: PathBase) -> String {
    code(&format!("`{}", base.tag()))
}

fn unknown_word(vocabulary: Vocabulary, tag: &str, offered: &[String]) -> String {
    let nearest = near_names(tag, offered.iter().map(String::as_str), 1);
    let suggestion = match nearest[..] {
        [near] if vocabulary.miss(tag).is_none() => {
            format!(" (did you mean {}?)", code(&format!("{TAG_PREFIX}{near}")))
        }
        _ => String::new(),
    };
    let known: Vec<_> = offered
        .iter()
        .map(|tag| code(&format!("{TAG_PREFIX}{tag}")))
        .collect();
    let noun = indefinite(vocabulary.noun());
    format!(
        "{} is not {noun}; {noun} is one of {}{suggestion}",
        code(&format!("{TAG_PREFIX}{tag}")),
        known.join(", ")
    )
}

/// What a target that is no program is.
fn directory(target: &Target) -> String {
    match target {
        Target::File(path) if path.base == PathBase::Absolute && path.payload == "/" => {
            "'/' is the filesystem root, a directory".into()
        }
        _ => format!("{} is a directory", code(&target.to_string())),
    }
}

fn git_pointer(path: &str, cause: &GitPointerFailure) -> String {
    match cause {
        GitPointerFailure::Unclaimed(target) => format!(
            "the .git file or link at '{path}' points at '{target}', but that directory does not name this working tree back from within a repository, so `` `gitdir `` will not grant it; what is written inside the tree would otherwise choose the grant."
        ),
        GitPointerFailure::ByLink { target, link } => format!(
            "the .git file or link at '{path}' points at '{target}', which names this working tree by a path through the link '{link}'. Whoever may change that link would choose the grant, so `` `gitdir `` will not grant the directory."
        ),
        GitPointerFailure::NoGitdirLine => format!(
            "the .git entry at '{path}' is a file with no `gitdir:` line, so there is no git directory for `` `gitdir `` to name."
        ),
        GitPointerFailure::Unreadable(cause) => format!(
            "the .git file or link at '{path}', or what it names, cannot be read ({cause}), so `` `gitdir `` cannot say which git directory the grant covers."
        ),
    }
}

fn outside_home(
    base: PathBase,
    written: &str,
    resolved: &str,
    home: &str,
    xdg: Option<&str>,
    classification: HomeClassification,
) -> String {
    let place = tag(base);
    let var = match base {
        PathBase::Xdg(kind) => kind.env_var(),
        _ => base.tag(),
    };
    let clause = match xdg {
        None => format!(
            "{var} is unset, so the default base was used. Is HOME ({home:?}) set correctly?"
        ),
        Some(value) => format!(
            "{var}={value:?}: set it to a subpath of an absolute HOME, unset it to use the default base, or replace {place} in the policy with an `` `absolute `` path."
        ),
    };
    let via = if written == resolved {
        String::new()
    } else {
        format!(" (written {written:?})")
    };
    match classification {
        HomeClassification::Absolute => format!(
            "{place} resolves to {resolved:?}{via}, outside HOME ({home:?}); refusing to widen the grant.  {clause}"
        ),
        HomeClassification::Relative => format!(
            "{place} resolves to {resolved:?}{via}, but HOME ({home:?}) is relative, so containment cannot be established; refusing to widen the grant. Set HOME to an absolute path.  {clause}"
        ),
    }
}

fn unfit_subpath(base: PathBase, raw: &str, cause: RelativeSubpathRefusal) -> String {
    const DRIVE: &str = "a drive belongs in `` `absolute 'C:\\…' ``";
    let (this, word) = (tag(base), quote_word(raw));
    let why = match cause {
        RelativeSubpathRefusal::Empty => {
            let itself = code(&format!("`{} .", base.tag()));
            return format!("{this} needs a path; write {itself} for the base directory itself");
        }
        RelativeSubpathRefusal::Drive => format!("; {DRIVE}"),
        RelativeSubpathRefusal::MixedHead => ", which opens with two different separators".into(),
        RelativeSubpathRefusal::Rooted => {
            format!("; for {word} write {}", code(&format!("`absolute {word}")))
        }
        RelativeSubpathRefusal::NtObject => {
            ", an NT object-manager path, which no grant can name".into()
        }
        RelativeSubpathRefusal::Driveless => format!(", which names no drive; {DRIVE}"),
    };
    format!("{this} takes a relative path, not {word}{why}")
}

fn unfit_number(text: &str, cause: JsonValueNumberCause) -> String {
    match cause {
        JsonValueNumberCause::OutOfI64 => {
            format!("integer {text} is outside the supported integer range")
        }
        JsonValueNumberCause::NonFinite => {
            format!("number {text} is not representable as a finite Float")
        }
    }
}

/// Why `token` leads nowhere from `at`.
fn lost(at: &str, token: &str, cause: &JsonPointerCause) -> String {
    let here = if at.is_empty() {
        "the document".into()
    } else {
        format!("`{at}`")
    };
    match cause {
        JsonPointerCause::MissingMember(keys) => {
            let keys: Vec<_> = keys.iter().map(|key| format!("`{key}`")).collect();
            let keys = if keys.is_empty() {
                "none".into()
            } else {
                keys.join(", ")
            };
            format!("{here} has no member `{token}`; its keys are {keys}")
        }
        JsonPointerCause::NoElement(count) => format!(
            "{here} has {}, none numbered `{token}`",
            plural(count.to_u64(), "element")
        ),
        JsonPointerCause::Scalar(shape) => {
            let shape = match shape {
                JsonShape::Null => "null",
                JsonShape::Bool => "a boolean",
                JsonShape::Number => "a number",
                JsonShape::String => "text",
                JsonShape::Array => "an array",
                JsonShape::Object => "an object",
            };
            format!("{here} is {shape}, which has nothing at `{token}`")
        }
    }
}

fn unequal(position: Option<&CsvPosition>, expected: Count, got: Count) -> String {
    let (subject, at) = position.map_or_else(
        || ("a CSV record".into(), String::new()),
        |CsvPosition { byte, line, record }| {
            (
                format!("line {line}"),
                format!(" (byte {byte}, record {record})"),
            )
        },
    );
    format!(
        "{subject} has {}, but the header has {}{at}",
        plural(got.to_u64(), "field"),
        plural(expected.to_u64(), "field")
    )
}

fn nonnegative_index_range(minimum: i64, maximum: i64) -> bool {
    matches!((minimum, maximum), (0, i64::MAX))
}

/// A group that remains open at a path separator.
fn opens_a_group(name: &str) -> bool {
    let count = |c| name.matches(c).count();
    count('{') > count('}') || count('[') > count(']')
}

impl AdmissionFailure {
    pub(crate) fn advice(&self) -> Option<&'static str> {
        let DecodeCause::Shape { expected, found } = &self.cause else {
            return None;
        };
        match (expected, found) {
            (Expected::Shape(ValueShape::Int), ActualValue::Float(_))
            | (Expected::Shape(ValueShape::Float), ActualValue::Int(_)) => Some(
                "JSON has one number type, and ral reads a whole number as an Int and a number with a fraction as a Float; `float` or `int` at the use accepts the other",
            ),
            (Expected::Shape(ValueShape::String), ActualValue::Int(_) | ActualValue::Float(_))
            | (Expected::Shape(ValueShape::Int | ValueShape::Float), ActualValue::Text(_)) => {
                Some(crate::syntax::BARE_WORD_IS_TEXT)
            }
            (Expected::Kind { heads, .. }, ActualValue::Text(_))
                if !heads.contains(&Head::String) =>
            {
                Some("read a number from text with `int` or `float`, or sort text with `sort-text`")
            }
            (Expected::Shape(ValueShape::Variant) | Expected::Tags(_), found)
                if !matches!(found, ActualValue::Variant(_)) =>
            {
                Some(
                    "a decoder produces no variants: a tag is matched only on a value the program built, or one a host answered",
                )
            }
            _ => None,
        }
    }
}

impl InvalidFailure {
    pub fn new(operation: String, cause: impl Into<InvalidCause>) -> Self {
        Self {
            operation,
            detail: Located {
                path: Vec::new(),
                cause: cause.into(),
            },
        }
    }

    pub fn decoding(operation: String, failure: DecodeFailure) -> Self {
        Self {
            operation,
            detail: failure.map(|cause| InvalidCause::Decode(*cause)),
        }
    }

    pub fn field(self, key: impl Into<String>) -> Self {
        self.at(Projection::Field(key.into()))
    }

    pub fn index(self, index: Count) -> Self {
        self.at(Projection::Index(index))
    }

    pub(crate) fn at(self, projection: Projection) -> Self {
        Self {
            detail: self.detail.at(projection),
            ..self
        }
    }

    fn intrinsic_description(&self) -> String {
        match (
            self.operation.as_str(),
            self.detail.path.as_slice(),
            &self.detail.cause,
        ) {
            (
                "nth",
                [Projection::Index(index)],
                InvalidCause::Range {
                    value,
                    minimum,
                    maximum,
                },
            ) if index.to_u64() == 0 && nonnegative_index_range(*minimum, *maximum) => {
                format!("list index must be a non-negative Int, got {value}")
            }
            (
                "round",
                [Projection::Index(index)],
                InvalidCause::Range {
                    minimum: 0,
                    maximum,
                    value,
                },
            ) if index.to_u64() == 1 => {
                format!("places must be between 0 and {maximum}, got {value}")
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
                _ => self.detail.cause.to_string(),
            },
            _ => self.detail.cause.to_string(),
        }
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
        if let InvalidCause::Argv { refused, .. } = &self.detail.cause {
            return vec![refused.remedy(&self.operation)];
        }
        let advice = match (
            &*self.operation,
            self.detail.path.as_slice(),
            &self.detail.cause,
        ) {
            (
                "glob" | "glob-all",
                [],
                InvalidCause::Path(PathFailure::Glob {
                    cause: GlobFailure::Syntax { component, .. },
                    ..
                }),
            ) if opens_a_group(component) => Some(
                "a `{…}` or `[…]` group matches within one name: write `{a,b}/x`, not `{a/x,b/x}`"
                    .into(),
            ),
            (
                "glob" | "glob-all",
                [],
                InvalidCause::Path(PathFailure::Glob {
                    cause: GlobFailure::PassesOver(path),
                    ..
                }),
            ) => Some(format!(
                "to list what is in it, glob and use the matches inside {}, where they are relative \
                 to it; to name it alone, leave out `glob`; to mean the pattern, put braces round \
                 its `[…]` or `{{…}}`: `{{[ab]}}`",
                code(&format!("within [dir: {}] {{ … }}", quote_word(path)))
            )),
            ("spawn", [], InvalidCause::TitleRequired) => {
                Some("spawn \"what it does\" { … }".into())
            }
            (
                "spawn" | "watch" | "detach",
                [],
                InvalidCause::Empty | InvalidCause::Multiline(_),
            ) => {
                Some("say what the work is in a few words, on one line: \"build the docs\"".into())
            }
            (
                "nth",
                [Projection::Index(index)],
                InvalidCause::Range {
                    minimum, maximum, ..
                },
            ) if index.to_u64() == 0 && nonnegative_index_range(*minimum, *maximum) => {
                Some("list indices are zero-based integers".into())
            }
            (
                "ints-to-bytes",
                [Projection::Index(_)],
                InvalidCause::Range {
                    minimum: 0,
                    maximum: 255,
                    ..
                },
            ) => Some("bytes must be Int values in range 0..255".into()),
            (
                "round",
                [Projection::Index(index)],
                InvalidCause::Range {
                    minimum: 0,
                    maximum: 308,
                    ..
                },
            ) if index.to_u64() == 1 => Some("0 rounds to a whole number, 2 to hundredths".into()),
            ("int", [], InvalidCause::NonIntegral(_)) => {
                Some("convert with floor, which returns an Int".into())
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
            (_, _, InvalidCause::Codec(CodecFailure::Utf8 { subject, .. })) => match subject {
                Utf8Subject::CapturedOutput => {
                    Some("to keep it as bytes, pipe it: `… | from-bytes`".into())
                }
                Utf8Subject::Input if self.operation == "bytes-to-string" => {
                    Some("`str $bytes` replaces invalid UTF-8 with \u{fffd}".into())
                }
                Utf8Subject::Input | Utf8Subject::Line(_) => {
                    Some("use from-bytes to keep raw bytes".into())
                }
                Utf8Subject::Path(_) => None,
            },
            (_, [], InvalidCause::Codec(CodecFailure::MatchCount { kind, matches, .. })) => {
                self.match_count_advice(*kind, *matches)
            }
            _ => None,
        };
        advice.map_or_else(|| self.detail.cause.advice(), |advice| vec![advice])
    }
}

impl InvalidCause {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Admission(cause) => cause.advice().into_iter().map(str::to_owned).collect(),
            Self::SharedOutput(_) => vec![
                "to send standard error there too, write `2>&1` in place of its own redirect"
                    .into(),
            ],
            Self::EchoUnit => vec![RefusedArg::Unit.remedy("echo")],
            Self::PackageName(_) => vec![
                "find the name with `apt search WORD`; the only options taken are `-y`, `-q`, `-qq` and `--no-install-recommends`, and none is needed"
                    .into(),
            ],
            Self::RangeTooLong { .. } => vec![
                "to count further without a list, let a block call itself last: `let go = { |i| if $[$i < $end] { …; go $[$i + 1] } else { () } }`"
                    .into(),
            ],
            Self::Decode(DecodeCause::Host(host)) => host.advice().to_vec(),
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
            Self::ProgramIsDirectory(Target::File(path)) if path.base == PathBase::Absolute && path.payload == "/" => vec![
                "To run every program write `` run: [`any] ``; for every program beneath a directory write `dir` before the path.".into()
            ],
            Self::ProgramIsDirectory(Target::File(path)) => vec![format!(
                "did you mean {}?", code(&Target::Dir(path.clone()).to_string())
            )],
            Self::Unwalkable { cause, .. } => vec![match cause.leaf.as_ref() {
                IoLeaf::Path(PathIoLeaf::Untraversable(folder)) => format!(
                    "A denial takes a link's target with it, so ral must see what it denies.  Deny the whole folder {folder} instead, or open it to yourself."
                ),
                _ => "A grant is resolved when it loads, so every name it passes through must be one ral can follow: is a link in a loop, or a path component not a directory?".into(),
            }],
            Self::GitPointer { cause, .. } => vec![match cause {
                GitPointerFailure::Unclaimed(_) => format!(
                    "A linked worktree's git directory is `worktrees/NAME` in its repository's and holds a `gitdir` file naming this tree's .git file; any other that lies apart from its tree holds `core.worktree` in its config.  Neither is so here.  Was the worktree moved?  `git worktree repair` rewrites both ends.  If this is the tree's own repository, as `git init --separate-git-dir` makes one, run `git config core.worktree <this tree>`.  Otherwise name the git directory explicitly in the policy instead of {}.", code("`gitdir")
                ),
                GitPointerFailure::ByLink { .. } => "Did you move the working tree, or a folder that holds it, and leave a link in its place?  Then have git write down the new place: run `git worktree repair` in a linked worktree, or `git config core.worktree <this tree, without links>` in any other.  If you did not make the link, trust neither it nor the .git file: a program may have put them there to reach that repository.".into(),
                GitPointerFailure::NoGitdirLine => format!(
                    "A worktree's or submodule's `.git` file holds one line, `gitdir: <path>`.  Is this file something else?  If the tree is not a repository, drop {} from the policy or replace it with an explicit path.", code("`gitdir")
                ),
                GitPointerFailure::Unreadable(_) => format!("Check that the user launching the session, and any grant around this one, can read the pointer and the git directory it names, or replace {} in the policy with an explicit path.", code("`gitdir")),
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
            Self::CommonDenied(name) => vec![format!("take {name} out of `deny: [env: …]`")],
            Self::RootExclusion(_) | Self::AnyExcluded => vec![
                "Name what to deny. A grant that opens no file says `allow: [read: []]`, one that writes none `` allow: [read: [`any]] ``, one that runs nothing `allow: [run: []]`; an extension only adds, so it cannot say so.".into(),
            ],
            _ => Vec::new(),
        }
    }
}

impl CodecFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::CsvMissingColumn { .. } => {
                vec!["name only columns that every row has, or give every row every column".into()]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(failure: &InvalidFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.to_string(), description);
        assert_eq!(failure.advice(), advice, "{description}");
    }

    fn invalid(operation: &str, cause: InvalidCause) -> InvalidFailure {
        InvalidFailure::new(operation.into(), cause)
    }

    fn range(minimum: i64, maximum: i64, value: i64) -> InvalidCause {
        InvalidCause::Range {
            value,
            minimum,
            maximum,
        }
    }

    #[test]
    fn a_grants_runtime_sigil_is_answered_with_its_selector() {
        let config = |suffix: &str| RuntimeSigilFailure::Xdg {
            kind: XdgKind::Config,
            suffix: suffix.into(),
        };
        for (suffix, rest) in [("", "."), (r"\x", "x"), ("/x", "x")] {
            for (sigil, description) in [
                (
                    RuntimeSigilFailure::Tilde(suffix.into()),
                    format!(
                        "'~' is not expanded in a grant; for a path under the home directory write `` `home {rest} ``"
                    ),
                ),
                (
                    config(suffix),
                    format!(
                        "`` `xdg:config `` is not expanded in a grant; write `` `xdg-config {rest} ``"
                    ),
                ),
            ] {
                assert_eq!(GrantFailure::RuntimeSigil(sigil).to_string(), description);
            }
        }
        for (failure, description) in [
            (
                GrantFailure::RuntimeSigil(RuntimeSigilFailure::UnknownXdg("xdg:nope".into())),
                "unknown xdg token 'xdg:nope'; the places are `` `xdg-config ``, `` `xdg-data ``, `` `xdg-cache ``, `` `xdg-state ``, `` `xdg-bin ``. Did you mean one of those?",
            ),
            (
                GrantFailure::EmptyPathSelector,
                "`` `path `` expands to zero absolute directories; PATH is empty, unset, or contains only relative entries",
            ),
        ] {
            assert_eq!(failure.to_string(), description);
        }
    }

    #[test]
    fn a_refused_argument_names_its_place_and_its_remedy() {
        let argv = invalid(
            "arbitrary-program",
            InvalidCause::Argv {
                found: ActualValue::List,
                refused: RefusedArg::List,
            },
        );
        let remedy = RefusedArg::List.remedy("arbitrary-program");
        check(
            &argv,
            "arbitrary-program: cannot pass a list as an argument",
            &[&remedy],
        );
        check(
            &argv.index(3u64.into()),
            "cannot pass a list as argument at index 3 to `arbitrary-program`",
            &[&remedy],
        );
        check(
            &invalid("echo", InvalidCause::EchoUnit).index(1u64.into()),
            "echo: element 1: cannot print Unit",
            &[&RefusedArg::Unit.remedy("echo")],
        );
    }

    #[test]
    fn a_range_is_described_by_the_bounds_it_has() {
        for (cause, description) in [
            (range(1, i64::MAX, 0), "must be at least 1, got 0"),
            (range(i64::MIN, 10, 11), "must be at most 10, got 11"),
            (range(0, 255, 256), "256 is outside 0..=255"),
            (
                InvalidCause::HalfOpenRange {
                    start: 5u64.into(),
                    end: 5u64.into(),
                },
                "end must be greater than start (the range [start, end) is half-open), got start=5, end=5",
            ),
        ] {
            assert_eq!(cause.to_string(), description);
        }
    }

    #[test]
    fn a_numeric_remedy_is_given_only_at_its_own_operand() {
        const BYTES: &str = "bytes must be Int values in range 0..255";
        for (operation, index, cause, description, advice) in [
            (
                "nth",
                0,
                range(0, i64::MAX, -1),
                "nth: element 0: list index must be a non-negative Int, got -1",
                "list indices are zero-based integers",
            ),
            (
                "round",
                1,
                range(0, 308, 309),
                "round: element 1: places must be between 0 and 308, got 309",
                "0 rounds to a whole number, 2 to hundredths",
            ),
            (
                "ints-to-bytes",
                7,
                range(0, 255, 256),
                "ints-to-bytes: element 7: 256 is outside 0..=255",
                BYTES,
            ),
        ] {
            let at = |operation, index: u64| invalid(operation, cause.clone()).index(index.into());
            check(&at(operation, index), description, &[advice]);
            let mut elsewhere = vec![
                at("other", index),
                invalid(operation, cause.clone()),
                invalid(operation, cause.clone()).field("x"),
            ];
            if operation != "ints-to-bytes" {
                elsewhere.push(at(operation, 1 - index));
            }
            for failure in elsewhere {
                assert_eq!(failure.advice(), [] as [String; 0], "{failure:?}");
            }
        }
        check(
            &invalid("round", range(0, 17, 18)).index(1u64.into()),
            "round: element 1: places must be between 0 and 17, got 18",
            &[],
        );
    }

    #[test]
    fn utf8_advice_is_for_the_subject_that_can_take_it() {
        for (subject, advice) in [
            (
                Utf8Subject::Input,
                &["use from-bytes to keep raw bytes"][..],
            ),
            (
                Utf8Subject::Line(2u64.into()),
                &["use from-bytes to keep raw bytes"],
            ),
            (
                Utf8Subject::CapturedOutput,
                &["to keep it as bytes, pipe it: `… | from-bytes`"],
            ),
            (Utf8Subject::Path("file.bin".into()), &[]),
        ] {
            let cause = Utf8Failure {
                valid_up_to: 0u64.into(),
                error_len: None,
            };
            let codec = InvalidCause::Codec(CodecFailure::Utf8 { subject, cause });
            assert_eq!(invalid("other", codec).advice(), advice);
        }
    }

    #[test]
    fn a_hosts_decode_cause_keeps_its_advice() {
        let cause = DecodeCause::host(&super::super::host::TestCause {
            message: "bad spelling".into(),
            advice: vec!["first hint".into(), "second hint".into()],
        });
        let failure = DecodeFailure::new(cause).field("target");
        check(
            &InvalidFailure::decoding("ask".into(), failure),
            "ask: field \"target\": bad spelling",
            &["first hint", "second hint"],
        );
    }
}
