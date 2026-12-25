//! The type errors the checker raises: a structural cause, the provenance of
//! the failed constraint, and a span.  Their user-facing prose is in `explain.rs`.

use super::table::{Table, Vocab};
use super::unify::WeakSource;
use crate::source::Span;
use crate::syntax::{BinaryOp, Name};
use crate::ty::{CompIx, CompShape, GradeShape, Graph, Kind, Label, RefusedArg, ValIx, ValShape};
use std::sync::Arc;

/// Which commands an arm stands in for; its value is their output.
#[derive(Debug, Clone)]
pub enum Standing {
    /// A named command.
    Command(Name),
    /// The catch-all `handler:`, for every command in its extent.
    EveryCommand,
}

/// What a failed unification tells the generator: the structural error and the
/// provenance of the clashing nodes themselves.
#[derive(Debug, Clone)]
pub(crate) struct UnifyError {
    pub(crate) kind: TypeErrorKind,
    pub(crate) weak: Option<super::unify::WeakSource>,
    pub(crate) committed_at: Option<Span>,
    /// Two producers' clash caused by their payloads': the payloads' own.
    pub(crate) payload: Option<Box<Self>>,
}

/// Boxed so `Result<_, Box<UnifyError>>` stays pointer-sized on recursive stacks.
pub(super) type UnifyResult<T = ()> = Result<T, Box<UnifyError>>;

/// A failed constraint with the reason it was raised under; boxed, being large.
pub(super) type Clash = Box<(UnifyError, Reason)>;

/// A map key whose hint `explain.rs` words.
#[derive(Debug, Clone, Copy)]
pub enum Collection {
    Handlers,
    Env,
}

/// A call's head: its name, or `None` for a block that has none.
#[derive(Debug, Clone)]
pub struct Callee(pub(super) Option<Name>);

/// The parameter that an argument fills.
#[derive(Debug, Clone)]
pub struct Slot {
    pub(super) callee: Callee,
    pub(super) param: Option<Name>,
    /// Its number in the call, from 1, where the call has several.
    pub(super) nth: Option<usize>,
}

/// An argument that its parameter refuses.
#[derive(Debug, Clone)]
pub struct Argument {
    pub(super) slot: Slot,
    /// The variable that it is, when it is one.
    pub(super) name: Option<Name>,
    /// The whole types of the parameter and of the argument, which the clash
    /// may lie deep inside.
    pub(super) types: Graph<[ValIx; 2]>,
    /// What is wrong with a bare numeral that its kind cannot hold, which a
    /// command line reads as text.
    pub(super) too_large: Option<String>,
    /// What made the parameter what it is was an argument too, in a call that
    /// the function makes to itself.
    pub(super) recursive: bool,
}

/// What the arguments left over of a call met.
#[derive(Debug, Clone)]
pub struct Spent {
    /// What took the last that was taken.
    pub(super) by: Callee,
    /// The call of it, or `None` if it never returns.
    pub(super) gives: Option<Graph<[CompIx; 1]>>,
    /// The head's last parameter is a list, and no block took any.
    pub(super) list: bool,
}

/// A form of which one part gives the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    If,
    Case,
    Try,
    Exits,
    /// `a ? b`.
    Chain,
    And,
    Or,
}

/// Why the inferencer demanded that two types agree.
///
/// Present exactly on constraint failures; a direct diagnosis stands alone
/// with `reason: None`.  Data only — the sentence each turns into is
/// composed in `explain.rs`.
#[derive(Debug, Clone)]
pub enum Reason {
    /// A call's head against its next argument and result, a function put in
    /// itself; one that takes no more is an [`TypeErrorKind::ArgumentCount`].
    Call,
    /// A call's head against the thunk shape it must have.
    Head {
        name: Option<String>,
    },
    ListPattern,
    RecordPattern,
    Argument(Box<Argument>),
    /// What a block written as an argument does, against what its parameter
    /// wants of it; `params` are the block's own.
    Block {
        slot: Slot,
        params: Vec<Option<Name>>,
    },
    /// What `fail` or `raise` is given, against the record it takes.
    Claim,
    /// An arm against the parameters its slot hands it.
    HandlerParams(Standing),
    /// A map key's value against the map it declares.
    Collection(Collection),
    /// A plugin's `` `key `` entry against its binding.
    Keybinding,
    /// Held to a total table's record type; only a clash of its label set is
    /// worded here (`table_clash`).
    Declared(&'static Table),
    /// `key`, held to a list of a total table's type, against a value that is
    /// no list, or an element that is no record; `written` is how to write one.
    Each {
        key: &'static str,
        table: &'static Table,
        written: &'static str,
    },
    /// A pipeline stage forced to `Return` shape: a stage still waiting for an
    /// argument is not a computation that can run.
    PipelineStageShape,
    /// A statement in sequence or program tail checked for `Return` shape.
    DiscardedValueShape,
    /// The same of the body of an `if` without `else`.
    ElselessBody,
    /// A redirect scopes a ready computation, not a future application; how
    /// the first one is written.
    RedirectShape(&'static str),
    /// An unresolved computation forced to `Return` shape to read its value.
    ReturnShape,
    /// An arm against the command it stands in for: its value is its output.
    StandsIn(Standing),
    /// A non-final pipeline stage against `Unit`: a stage feeds the next by
    /// writing.  `stage` and `next` are the two heads, when they are named.
    PipelineStageWrites {
        stage: Option<String>,
        next: Option<String>,
    },
    IfCond,
    /// A held `if` arm against the block it must be.
    IfArm,
    /// A form's parts against one another, where exactly one of them gives the
    /// result; `many` when there are more than two.
    Join {
        form: Join,
        many: bool,
    },
    /// A `try` handler against the one-argument function shape it must have.
    TryHandler,
    /// The statuses `exits` lists, against `[Int]`.
    ExitCodes,
    /// An `exits` handler against the function of a status it must be.
    ExitsHandler,
    /// A `guard` body takes the resource and produces the guard's result.
    GuardBody,
    /// A `guard` release takes the resource and ending, then produces a discarded value.
    GuardRelease,
    /// A scope form's body against the thunk shape every control wrapper expects.
    ScopeBody,
    /// A `spawn`'s title against `String`.
    SpawnTitle,
    /// The handler an arm names, against the function of the payload it must be.
    CaseArmHandler,
    /// The same of a `_:` arm, applied to the variant.
    CaseRestHandler,
    /// A written `case` arm against the function of one payload it must be.
    CaseArm,
    CaseScrutinee,
    /// The scrutinee's solved labels, and whether its row is open, against
    /// the labels the arms cover.
    CaseCoverage {
        produced: Vec<Label>,
        open: bool,
        arms: Vec<Label>,
        /// A `_:` arm covers every tag the others do not.
        rest: bool,
    },
    ListElem,
    ListSpread,
    MapKey,
    MapElem,
    /// A `...x` inside a record literal, which updates fields; `base` is the
    /// spread's own name when it is a written variable.
    RecordUpdate {
        base: Option<String>,
    },
    /// A `...x` inside a map literal, which copies entries.
    MapSpread,
    /// A written option's value against the type the form declares at `key`.
    OptionField {
        form: &'static str,
        key: &'static str,
    },
    /// A written option's value against the closed set of tags a vocabulary names;
    /// the innermost one the clash met.
    Vocabulary(&'static Vocab),
    /// A tag's payload against what the vocabulary gives it, a handler's type.
    Payload(&'static Vocab),
    /// An arm that arrived as a value, against the block an arm is.
    HandlerArm,
    /// The `!` operator's operand against the block shape it forces.
    ForceOperand,
    /// The coercion the checker itself inserted, `cap` and `decode`: no user
    /// sentence ever needs it.
    Capture,
    NotOperand,
    /// One part of an interpolated string.
    Interpolation,
    /// A redirect's operand: a path, or the text `<<` feeds.
    RedirectOperand,
    /// An operand against what its operator takes, `op` being `None` for unary
    /// `-`; `name` is its own when it is a written variable.
    Operand {
        op: Option<BinaryOp>,
        name: Option<Name>,
        /// Both sides are text.
        texts: bool,
    },
    /// An operator's right side against its left.
    Operands(BinaryOp),
    MapIndexKey,
    RecordFieldRead,
    ListPositionRead,
    /// A computed key reads a map.
    MapKeyRead,
    /// What a recursive group's member returns, against what its uses in the
    /// group make of it.
    LetRecSelf {
        name: Name,
    },
}

/// Which stage-root redirect answers a stage's reads, and so leaves nothing
/// for the wire feeding it.  Only these two forms bind standard input; the
/// writing modes cannot appear here.
#[derive(Debug, Clone, Copy)]
pub enum StdinFeed {
    /// `< f` — a file supplies the stage's standard input.
    File,
    /// `<< w` — a word supplies it.
    HereString,
}

impl StdinFeed {
    /// How the user spelled it.
    pub(crate) fn spelling(self) -> &'static str {
        match self {
            Self::File => "<",
            Self::HereString => "<<",
        }
    }
}

/// What a refused spread was aimed at — as much of the head as the refusing
/// site can name, which is all the rewrite needs.
#[derive(Debug, Clone)]
pub enum SpreadHead {
    /// A builtin, whose signature declares both name and arity.
    Builtin {
        name: String,
        arity: usize,
        list_last: bool,
    },
    /// Any other applied head — a lambda, a parameter, a bound name — whose
    /// arity is not yet known, and need never be for the spread to be wrong.
    Applied,
}

/// How a refused binding closes on itself without crossing data.
/// An argument path stays an argument path through nested thunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleVia {
    Applied,
    Argument,
    Returns,
}

/// The written shape that prevents an options table from being checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unwritten {
    Nothing,
    Let,
    Variable(String),
    Spread,
    Computed,
    Map,
    List,
    Block { params: usize },
    Unit,
    Value,
}

/// The structural cause of a type error, raised by the unifier or inferencer.
/// The solver attaches the span; `explain.rs` renders it.
///
/// The types share a snapshot so shared variables print with the same name.
#[derive(Debug, Clone)]
pub enum TypeErrorKind {
    /// A public definition of a module or loaded file leaves a boundary result
    /// undecided where no later unit could use it.
    UndecidedExport {
        name: String,
        scheme: Arc<crate::ty::Scheme>,
        source: super::unify::WeakSource,
    },
    /// An earlier unit left a weak shape beneath a function or handle.
    DelayedResidual {
        name: String,
        scheme: Arc<crate::ty::Scheme>,
    },
    RecursiveRow,
    /// Nesting past the unifier's depth ceiling — a stack-overflow guard.
    TypeTooDeep,
    /// A binding whose structure reaches its own variable along non-data
    /// edges alone: a recursive type must pass through a list, map, record or
    /// variant.
    CyclicType {
        via: CycleVia,
    },
    /// Two values that differ, entered as `[expected, actual]`.
    TyMismatch {
        types: Graph<[ValIx; 2]>,
    },
    /// A variable's kind, imposed at `witness`, does not admit `found`'s head.
    KindMismatch {
        found: Graph<[ValIx; 1]>,
        kind: Kind,
        witness: Option<Span>,
    },
    /// A boundary's result was to be `()`, which its kind excludes.
    ReadAsUnit {
        /// The boundary, if known: not when an earlier unit did the reading.
        name: Option<Arc<str>>,
        witness: Option<Span>,
    },
    /// Two computations that differ, entered as `[expected, actual]`.
    CompTyMismatch {
        types: Graph<[CompIx; 2]>,
    },
    /// A label a closed row lacks; the label's alphabet says whether the row
    /// is a record's or a variant's.
    RowExtraField {
        label: Label,
        /// The labels the rejecting record does have, so the message can offer
        /// the alternatives and not only the miss.  Empty when neither side had
        /// concrete labels to name.
        known: Vec<String>,
    },
    RowMissingField {
        label: Label,
    },
    /// A written options key that its table does not name.
    UnknownKey {
        form: &'static str,
        key: String,
        offered: Vec<&'static str>,
    },
    /// A file's tail does not end in its table's options.  `unit_ok` is false
    /// only for a total table, which `()` cannot stand for.
    OptionsNotWritten {
        form: &'static str,
        found: Unwritten,
        offered: Vec<&'static str>,
        unit_ok: bool,
    },
    /// A nested table is not a written record.
    TableNotWritten {
        key: &'static str,
        first: Option<&'static str>,
        found: Unwritten,
    },
    /// Keys missing from a written total table, in declaration order.
    OptionsMissing {
        form: &'static str,
        missing: Vec<&'static str>,
        blanks: Vec<Option<&'static str>>,
    },
    /// A non-function value in head position; shares T0011 with `CompTyMismatch`.
    CommandNotFunction {
        ty: Graph<[ValIx; 1]>,
    },
    /// `case` arms do not match the scrutinee row — missing and extra, together.
    CaseNotExhaustive {
        missing: Vec<String>,
        extra: Vec<String>,
    },
    /// `case` scrutinee is concretely not a variant — no tag to dispatch on.
    CaseOnNonVariant {
        ty: Graph<[ValIx; 1]>,
    },
    /// `within`, `try`, `guard`, `grant`, or `audit` named in value position.
    ControlOperatorAsValue {
        name: String,
    },
    HandlerNotFirstClass {
        name: String,
    },
    BuiltinNotFirstClass {
        name: String,
    },
    /// `$name` names nothing in scope; `suggestions` are the nearest names
    /// that are.
    UnboundVariable {
        name: String,
        suggestions: Vec<String>,
        /// The longest bound prefix of `name` that ends before a `-`.
        boundary: Option<String>,
        /// Written `$(name)`, which other shells read as running `name`.
        parenthesised: bool,
    },
    /// A binding of data run as a program: a bare head, `$name args`, or `!$name`.
    HeadBoundToValue {
        name: String,
        ty: Graph<[ValIx; 1]>,
    },
    /// A call short of arguments where it must run, or with some left over.
    ArgumentCount {
        callee: Callee,
        params: Vec<Option<Name>>,
        given: usize,
        /// Where some are left over.
        spent: Option<Spent>,
    },
    /// A block written where something must run, which takes `params`.
    BlockWaits {
        params: Vec<Option<Name>>,
    },
    /// A `from-*` decoder reads the byte channel — no argument slot to fill.
    DecoderTakesNoArgument {
        name: String,
    },
    /// `...` in the argument list of a value.  A spread is the notation of an
    /// argv, which only a command, an external, or a handler has; a value takes
    /// its arguments by application, at an arity its own type declares.
    SpreadIntoApplication {
        head: SpreadHead,
    },
    /// A known argument type rejected by external argv validation. Deferred
    /// shapes are still checked as values before spawning.
    ExecArgNotText {
        command: String,
        ty: Graph<[ValIx; 1]>,
        refused: RefusedArg,
        /// Whether a handler was in scope at the written bare head.
        handled: bool,
    },
    /// An index on a literal, `'x'[f]`: it binds to that word alone, so this
    /// is `cmd 'x'[f]` meant as `!{cmd 'x'}[f]`.  Both spelled as written.
    IndexOnLiteral {
        literal: String,
        key: String,
    },
    /// A pipe edge into a stage whose own root binds standard input.  The feed
    /// answers every read the stage makes, for the stage's whole run, so the
    /// producer on the other side of the `|` works for nobody.
    DeadPipeEdge {
        feed: StdinFeed,
    },
}

impl TypeErrorKind {
    /// Two computations of different shapes: a function against a ready one,
    /// or a value producer against a command.
    pub(crate) fn is_shape_clash(&self) -> bool {
        let Self::CompTyMismatch { types } = self else {
            return false;
        };
        let [expected, actual] = types.root();
        self.is_arity_clash()
            || matches!(
                (types[expected].shape, types[actual].shape),
                (
                    CompShape::Return(GradeShape::Value, _),
                    CompShape::Return(GradeShape::Output, _)
                ) | (
                    CompShape::Return(GradeShape::Output, _),
                    CompShape::Return(GradeShape::Value, _)
                )
            )
    }

    /// Translate a failed equation using only its solved types and provenance.
    /// `weak` is the read the equation met, if it met one.
    pub fn reported(self, reason: &Reason, weak: Option<&WeakSource>) -> Self {
        match (reason, self) {
            (
                _,
                Self::KindMismatch {
                    found,
                    kind: Kind::Nonunit,
                    witness,
                },
            ) if found[found.root()[0]].shape == ValShape::Unit => Self::ReadAsUnit {
                // Of several reads in one class, the one that imposed the kind.
                name: match weak {
                    Some(WeakSource::Boundary { name, span }) if *span == witness => {
                        Some(name.clone())
                    }
                    _ => None,
                },
                witness,
            },
            (Reason::Head { name }, Self::TyMismatch { types }) => {
                let ty = match odd_one(types, |shape| matches!(shape, ValShape::Thunk(_))) {
                    Ok(ty) => ty,
                    Err(types) => return Self::TyMismatch { types },
                };
                match name {
                    Some(name) => Self::HeadBoundToValue {
                        name: name.clone(),
                        ty,
                    },
                    None => Self::CommandNotFunction { ty },
                }
            }
            (Reason::CaseScrutinee, Self::TyMismatch { types }) => {
                match odd_one(types, |shape| matches!(shape, ValShape::Variant(_))) {
                    Ok(ty) => Self::CaseOnNonVariant { ty },
                    Err(types) => Self::TyMismatch { types },
                }
            }
            (
                Reason::CaseCoverage {
                    produced,
                    open,
                    arms,
                    rest,
                },
                kind @ (Self::RowExtraField { .. } | Self::RowMissingField { .. }),
            ) => {
                let mut missing: Vec<_> = produced
                    .iter()
                    .filter(|label| !*rest && !arms.contains(label))
                    .map(ToString::to_string)
                    .collect();
                missing.sort_unstable();
                let extra: Vec<_> = if *open {
                    Vec::new()
                } else {
                    arms.iter()
                        .filter(|label| !produced.contains(label))
                        .map(ToString::to_string)
                        .collect()
                };
                if missing.is_empty() && extra.is_empty() {
                    kind
                } else {
                    Self::CaseNotExhaustive { missing, extra }
                }
            }
            (_, kind) => kind,
        }
    }

    /// Two types that differ, rather than one that is ill-formed or a label amiss.
    pub(crate) const fn is_type_clash(&self) -> bool {
        matches!(
            self,
            Self::TyMismatch { .. } | Self::CompTyMismatch { .. } | Self::KindMismatch { .. }
        )
    }

    /// A function against a ready computation.
    pub(crate) fn is_arity_clash(&self) -> bool {
        let Self::CompTyMismatch { types } = self else {
            return false;
        };
        let [expected, actual] = types.root();
        matches!(
            (types[expected].shape, types[actual].shape),
            (CompShape::Fun(..), CompShape::Return(..))
                | (CompShape::Return(..), CompShape::Fun(..))
        )
    }

    /// Stable per-phase error code (`T####`).
    pub fn code(&self) -> &'static str {
        match self {
            Self::UndecidedExport { .. } => "T0082",
            Self::DelayedResidual { .. } => "T0083",
            Self::RecursiveRow => "T0002",
            Self::TypeTooDeep => "T0003",
            Self::CyclicType { .. } => "T0073",
            Self::KindMismatch { .. } | Self::ReadAsUnit { .. } => "T0074",
            Self::TyMismatch { .. } => "T0010",
            Self::CompTyMismatch { .. }
            | Self::CommandNotFunction { .. }
            | Self::ArgumentCount { .. }
            | Self::BlockWaits { .. } => "T0011",
            Self::RowExtraField { .. } => "T0020",
            Self::RowMissingField { .. } => "T0021",
            Self::UnknownKey { .. } => "T0076",
            Self::OptionsNotWritten { .. } => "T0077",
            Self::TableNotWritten { .. } => "T0079",
            Self::OptionsMissing { .. } => "T0081",
            Self::CaseNotExhaustive { .. } => "T0030",
            Self::CaseOnNonVariant { .. } => "T0032",
            Self::ControlOperatorAsValue { .. } => "T0040",
            Self::HandlerNotFirstClass { .. } => "T0041",
            Self::BuiltinNotFirstClass { .. } => "T0042",
            Self::DecoderTakesNoArgument { .. } => "T0054",
            Self::SpreadIntoApplication { .. } => "T0056",
            Self::ExecArgNotText { .. } => "T0057",
            Self::IndexOnLiteral { .. } => "T0063",
            Self::DeadPipeEdge { .. } => "T0070",
            Self::UnboundVariable { .. } => "T0071",
            Self::HeadBoundToValue { .. } => "T0072",
        }
    }
}

/// The one side of a mismatch whose head `is` refuses, when the other's
/// accepts; otherwise the mismatch back.
fn odd_one(
    types: Graph<[ValIx; 2]>,
    is: impl Fn(&ValShape) -> bool,
) -> Result<Graph<[ValIx; 1]>, Graph<[ValIx; 2]>> {
    let [expected, actual] = types.root();
    match (is(&types[expected].shape), is(&types[actual].shape)) {
        (true, false) => Ok(types.reroot(|_| [actual])),
        (false, true) => Ok(types.reroot(|_| [expected])),
        _ => Err(types),
    }
}

/// A name that `let` bound to what `callee` returned, and `callee` returns `()`.
#[derive(Debug, Clone)]
pub(crate) struct UnitCall {
    pub(crate) name: String,
    pub(crate) callee: String,
}

/// Where a binding ran a computation nothing had yet described, and so
/// decided it returns a value; `head` names it, when it is written.
#[derive(Debug, Clone)]
pub(crate) struct Commitment {
    pub(crate) at: Span,
    pub(crate) head: Option<String>,
}

/// A located type error: span, structural cause, and constraint provenance.
#[derive(Debug, Clone)]
pub struct TypeError {
    pub pos: Option<Span>,
    pub kind: TypeErrorKind,
    pub(crate) reason: Option<Reason>,
    /// The failed constraint met a weak variable, or the type one was fixed to.
    pub(crate) weak: Option<super::unify::WeakSource>,
    /// The failed constraint concerned a name a `let` bound to what a call returned,
    /// which was `()`.
    pub(crate) unit: Option<UnitCall>,
    /// The failed constraint met a shape a binding decided by default.
    pub(crate) committed: Option<Commitment>,
    /// Where the other side of the clash stands, if it is written: an earlier
    /// part of a join, an operator's left side, or a use of a recursive result.
    pub(crate) other: Option<Span>,
    /// The two whole types that met, where the clash itself may lie deep inside.
    pub(crate) whole: Option<TypeErrorKind>,
}

impl TypeError {
    pub(crate) const fn at(pos: Option<Span>, kind: TypeErrorKind) -> Self {
        Self {
            pos,
            kind,
            reason: None,
            weak: None,
            unit: None,
            committed: None,
            other: None,
            whole: None,
        }
    }

    /// The IR drops the parentheses of `$(name)`; `source`, which `pos`
    /// indexes, keeps them.
    pub(crate) fn read_parentheses(&mut self, source: &str) {
        if let TypeErrorKind::UnboundVariable {
            name,
            parenthesised,
            ..
        } = &mut self.kind
            && let Some(written) = self.pos.and_then(|pos| source.get(pos.range()))
        {
            *parenthesised = written.contains(&format!("$({name})"));
        }
    }

    /// The optional guidance sentence for this error, composed in `explain.rs`.
    pub fn hint(&self) -> Option<String> {
        super::explain::hint(self)
    }
}

impl std::fmt::Display for TypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let msg = self.message();
        match self.pos {
            Some(sp) => write!(f, "@{}..{}: {}", sp.start, sp.end, msg),
            None => write!(f, "{msg}"),
        }
    }
}

/// Mismatches between declared types, for tests of their prose.
#[cfg(test)]
impl TypeErrorKind {
    /// Two values, their variables shared.
    pub(crate) fn of_tys(expected: &crate::ty::Ty, actual: &crate::ty::Ty) -> Self {
        let mut u = super::unify::Unifier::new();
        let tys = u.embed_tys([expected, actual]);
        Self::TyMismatch {
            types: u.show_tys(tys),
        }
    }

    /// Two computations, their variables shared.
    pub(crate) fn of_comps(expected: &crate::ty::CompTy, actual: &crate::ty::CompTy) -> Self {
        let mut u = super::unify::Unifier::new();
        let comps = u.embed_comps([expected, actual]);
        Self::CompTyMismatch {
            types: u.show_comps(comps),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::{CompTy, Grade, Ix, Ty, show};

    fn mismatch(expected: &Ty, actual: &Ty) -> TypeErrorKind {
        TypeErrorKind::of_tys(expected, actual)
    }

    fn shown(ty: &Graph<[ValIx; 1]>) -> String {
        let [shown] = show(ty, ty.root().map(Ix::Val));
        shown
    }

    #[test]
    fn reported_head_failures_name_bound_values_or_unnamed_heads() {
        let thunk = Ty::thunk(CompTy::pure(Ty::unit()));
        for (expected, actual) in [(&thunk, &Ty::string()), (&Ty::string(), &thunk)] {
            for name in [Some("f".to_string()), None] {
                let reported =
                    mismatch(expected, actual).reported(&Reason::Head { name: name.clone() }, None);
                match (name, reported) {
                    (Some(want), TypeErrorKind::HeadBoundToValue { name, ty }) => {
                        assert_eq!(name, want);
                        assert_eq!(shown(&ty), "String");
                    }
                    (None, TypeErrorKind::CommandNotFunction { ty }) => {
                        assert_eq!(shown(&ty), "String");
                    }
                    (_, other) => panic!("not a head diagnosis: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn reported_preserves_failures_that_are_not_the_reason_target() {
        let reasons = [
            Reason::Head {
                name: Some("f".into()),
            },
            Reason::Head { name: None },
            Reason::CaseScrutinee,
            Reason::CaseCoverage {
                produced: vec![],
                open: false,
                arms: vec![],
                rest: false,
            },
            Reason::PipelineStageShape,
            Reason::DiscardedValueShape,
            Reason::Call,
        ];
        for reason in reasons {
            let kept = mismatch(&Ty::int(), &Ty::string()).reported(&reason, None);
            assert!(matches!(kept, TypeErrorKind::TyMismatch { .. }));
            assert_eq!(
                kept.render_message(),
                "couldn't match type Int with type String"
            );
            assert!(matches!(
                TypeErrorKind::CyclicType {
                    via: CycleVia::Applied
                }
                .reported(&reason, None),
                TypeErrorKind::CyclicType {
                    via: CycleVia::Applied
                }
            ));
            assert!(matches!(
                TypeErrorKind::of_comps(
                    &CompTy::pure(Ty::int()),
                    &CompTy::ret(Grade::Output, Ty::unit())
                )
                .reported(&reason, None),
                TypeErrorKind::CompTyMismatch { .. }
            ));
        }
    }

    #[test]
    fn shape_clashes_are_arity_or_grade_disagreements_only() {
        let value = CompTy::pure(Ty::int());
        let command = CompTy::ret(Grade::Output, Ty::unit());
        let function = CompTy::arrows([Ty::int()], value.clone());
        for (expected, actual, shape) in [
            (&value, &function, true),
            (&function, &command, true),
            (&value, &command, true),
            (&command, &value, true),
            (&value, &CompTy::pure(Ty::string()), false),
            (&function, &function, false),
        ] {
            assert_eq!(
                TypeErrorKind::of_comps(expected, actual).is_shape_clash(),
                shape,
                "{expected:?} against {actual:?}"
            );
        }
        assert!(!mismatch(&Ty::int(), &Ty::string()).is_shape_clash());
    }
}
