//! The type errors the checker raises: a structural cause, the provenance of
//! the failed constraint, and a span.  Their user-facing prose is in `explain.rs`.

use super::table::Vocab;
use crate::ir::BinaryOp;
use crate::source::Span;
use crate::ty::{CompIx, CompShape, GradeShape, Graph, Kind, Label, RefusedArg, ValIx, ValShape};

/// Which commands an arm stands in for; its value is their output.
#[derive(Debug, Clone)]
pub enum Standing {
    /// A named command.
    Command(String),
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
}

/// Boxed so `Result<_, Box<UnifyError>>` stays pointer-sized on recursive stacks.
pub(super) type UnifyResult<T = ()> = Result<T, Box<UnifyError>>;

/// A failed constraint with the reason it was raised under; boxed, being large.
pub(super) type Clash = Box<(UnifyError, Reason)>;

/// A map key, whose hint its nouns word.
#[derive(Debug, Clone, Copy)]
pub enum Collection {
    Handlers,
    Env,
}

impl Collection {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Handlers => "handlers",
            Self::Env => "env",
        }
    }

    /// What the map relates: "command name to handler".
    pub(crate) fn relation(self) -> &'static str {
        match self {
            Self::Handlers => "command name to handler",
            Self::Env => "variable name to string",
        }
    }

    pub(crate) fn entry(self) -> &'static str {
        match self {
            Self::Handlers => "handler",
            Self::Env => "variable",
        }
    }

    /// One entry's label and value, as written.
    pub(crate) fn example(self) -> (&'static str, &'static str) {
        match self {
            Self::Handlers => ("ll", "{ |args| … }"),
            Self::Env => ("EDITOR", "'…'"),
        }
    }
}

/// A builtin still waiting for arguments where a ready computation is needed.
#[derive(Debug, Clone)]
pub struct UnderAppliedBuiltin {
    pub name: String,
    pub expected: usize,
    pub got: usize,
}

/// Why the inferencer demanded that two types agree.
///
/// Present exactly on constraint failures; a direct diagnosis stands alone
/// with `reason: None`.  Data only — the sentence each turns into is
/// composed in `explain.rs`.
#[derive(Debug, Clone)]
pub enum Reason {
    /// A call's head against its next argument and result.
    Call,
    /// A call's head, which returns a block, against its next argument: the
    /// block must be forced before it can be applied.  `callee` is the head's
    /// name, when it is written.
    CallsReturnedBlock {
        callee: Option<String>,
    },
    /// A call's head against the thunk shape it must have.
    Head {
        name: Option<String>,
    },
    ListPattern,
    RecordPattern,
    Argument,
    /// An arm against the parameters its slot hands it.
    HandlerParams(Standing),
    /// A map key's value against the map it declares.
    Collection(Collection),
    /// `keybindings:` against its list of bindings; a list, so no `Collection`.
    Keybindings,
    /// A pipeline stage forced to `Return` shape: a stage still waiting for an
    /// argument is not a computation that can run.
    PipelineStageShape {
        builtin: Option<UnderAppliedBuiltin>,
    },
    /// A discarded statement forced to `Return` shape: its value is thrown
    /// away, so it must be ready to run, not a `Fun` still waiting for an
    /// argument — [`PipelineStageShape`](Self::PipelineStageShape)'s sibling
    /// for a non-tail `Seq` part and the program's own value.
    DiscardedValueShape {
        builtin: Option<UnderAppliedBuiltin>,
    },
    /// A redirect scopes a ready computation, not a future application.
    RedirectShape,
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
    /// The `if` arms against one another.
    IfBranches,
    /// Shared by `try` and `?`, which elaborates to nested `try`.
    TryArms,
    /// A `try` handler against the one-argument function shape it must have.
    TryHandler,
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
    /// The `case` arms against one another, where exactly one of them runs.
    CaseArms,
    CaseScrutinee,
    /// The scrutinee's solved labels, and whether its row is open, against
    /// the labels the arms cover.
    CaseCoverage {
        produced: Vec<Label>,
        open: bool,
        arms: Vec<Label>,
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
        key: String,
    },
    /// A written option's value against the closed set of tags a vocabulary names;
    /// the innermost one the clash met.
    Vocabulary(&'static Vocab),
    /// An arm that arrived as a value, against the block an arm is.
    HandlerArm,
    /// The `!` operator's operand against the block shape it forces.
    ForceOperand,
    /// The coercion the checker itself inserted, `cap` and `decode`: no user
    /// sentence ever needs it.
    Capture,
    NotOperand,
    /// Unary `-`'s operand, which must be a number.
    Negation,
    /// One part of an interpolated string.
    Interpolation,
    /// A redirect's operand: a path, or the text `<<` feeds.
    RedirectOperand,
    BinaryOperands(BinaryOp),
    MapIndexKey,
    RecordFieldRead,
    ListPositionRead,
    /// A computed key reads a map.
    MapKeyRead,
    /// A recursive group's member against its own use, including a call.
    LetRecSelf,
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

/// Where the options must be written, and whether a file may return a factory.
#[derive(Debug, Clone, Copy)]
pub enum OptionsContext {
    File { factory: bool },
    FactoryBody,
}

/// The structural cause of a type error, raised by the unifier or inferencer.
/// The solver attaches the span; `explain.rs` renders it.
///
/// The types an error shows are one snapshot entered at each of them, so a
/// variable they share is one node and prints as one name.
#[derive(Debug, Clone)]
pub enum TypeErrorKind {
    /// A module's public definition still leaves a boundary result undecided.
    UndecidedExport {
        name: String,
        scheme: std::sync::Arc<crate::ty::Scheme>,
        source: super::unify::WeakSource,
    },
    /// An earlier unit left a weak shape beneath a function or handle.
    DelayedResidual {
        name: String,
        scheme: std::sync::Arc<crate::ty::Scheme>,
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
        label: String,
    },
    /// The same label written twice in one record literal.  Every other
    /// precedence rule in a literal is first-wins; this one alone was
    /// last-wins, so it is refused rather than given a direction.
    DuplicateField {
        label: String,
    },
    /// A key the table knows and refuses: the advice it carries is the only
    /// thing the message has to say, so it is not folded into "unknown key".
    RefusedKey {
        form: &'static str,
        key: &'static str,
        advice: &'static str,
    },
    /// A written options key that its table does not name.
    UnknownKey {
        form: &'static str,
        key: String,
        offered: Vec<&'static str>,
    },
    /// A file's or factory body's tail does not write out its options.
    OptionsNotWritten {
        form: &'static str,
        found: Unwritten,
        offered: Vec<&'static str>,
        context: OptionsContext,
        unit_ok: bool,
    },
    /// A nested table is not a written record.
    TableNotWritten {
        key: &'static str,
        first: Option<&'static str>,
        found: Unwritten,
    },
    /// Required options missing from a written table, in declaration order.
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
    },
    /// A binding of data run as a program: a bare head, `$name args`, or `!$name`.
    HeadBoundToValue {
        name: String,
        ty: Graph<[ValIx; 1]>,
    },
    /// Wrong argument count for `name`, whose signature declares `expected`.
    BuiltinArity {
        name: String,
        expected: usize,
        got: usize,
        list_last: bool,
    },
    /// A `from-*` decoder reads the byte channel — no argument slot to fill.
    DecoderTakesNoArgument {
        name: String,
    },
    /// A decoder before a pipeline's last stage: it returns a value and
    /// writes nothing, so `next` is fed by nobody.
    DecoderMidPipeline {
        name: String,
        next: Option<String>,
    },
    /// `...` in the argument list of a value.  A spread is the notation of an
    /// argv, which only a command, an external, or a handler has; a value takes
    /// its arguments by application, at an arity its own type declares.
    SpreadIntoApplication {
        head: SpreadHead,
    },
    /// An argument whose type the exec boundary has no argument for.  An
    /// operating-system argument is one word, and `ty` is a shape with no single
    /// word to give — a list, a map, a block, a handle, bytes.
    ///
    /// Raised on a concrete type only: what a type variable hides here,
    /// `shell::exec::command::check_argv` still refuses at the spawn.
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
    pub fn reported(self, reason: &Reason) -> Self {
        match (reason, self) {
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
                },
                kind @ (Self::RowExtraField { .. } | Self::RowMissingField { .. }),
            ) => {
                let missing: Vec<_> = produced
                    .iter()
                    .filter(|label| !arms.contains(label))
                    .map(ToString::to_string)
                    .collect();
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
            (
                Reason::PipelineStageShape {
                    builtin: Some(builtin),
                }
                | Reason::DiscardedValueShape {
                    builtin: Some(builtin),
                },
                kind @ Self::CompTyMismatch { .. },
            ) if kind.is_arity_clash() => Self::BuiltinArity {
                name: builtin.name.clone(),
                expected: builtin.expected,
                got: builtin.got,
                list_last: false,
            },
            (_, kind) => kind,
        }
    }

    /// A function against a ready computation.
    fn is_arity_clash(&self) -> bool {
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
            Self::KindMismatch { .. } => "T0074",
            Self::TyMismatch { .. } => "T0010",
            Self::CompTyMismatch { .. } | Self::CommandNotFunction { .. } => "T0011",
            Self::RowExtraField { .. } => "T0020",
            Self::RowMissingField { .. } => "T0021",
            Self::DuplicateField { .. } => "T0022",
            Self::RefusedKey { .. } => "T0026",
            Self::UnknownKey { .. } => "T0076",
            Self::OptionsNotWritten { .. } => "T0077",
            Self::TableNotWritten { .. } => "T0079",
            Self::OptionsMissing { .. } => "T0081",
            Self::CaseNotExhaustive { .. } => "T0030",
            Self::CaseOnNonVariant { .. } => "T0032",
            Self::ControlOperatorAsValue { .. } => "T0040",
            Self::HandlerNotFirstClass { .. } => "T0041",
            Self::BuiltinNotFirstClass { .. } => "T0042",
            Self::BuiltinArity { .. } => "T0050",
            Self::DecoderTakesNoArgument { .. } => "T0054",
            Self::SpreadIntoApplication { .. } => "T0056",
            Self::ExecArgNotText { .. } => "T0057",
            Self::IndexOnLiteral { .. } => "T0063",
            Self::DeadPipeEdge { .. } => "T0070",
            Self::UnboundVariable { .. } => "T0071",
            Self::HeadBoundToValue { .. } => "T0072",
            Self::DecoderMidPipeline { .. } => "T0078",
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
}

impl TypeError {
    /// A literal that writes `label` twice, refused by the elaborator because
    /// the node it builds holds one value per key.
    pub(crate) fn duplicate_field(label: &str, at: Option<Span>) -> Self {
        Self {
            pos: at,
            kind: TypeErrorKind::DuplicateField {
                label: label.to_string(),
            },
            reason: None,
            weak: None,
            unit: None,
            committed: None,
        }
    }

    /// The optional guidance sentence for this error, composed in `explain.rs`.
    pub fn hint(&self) -> Option<String> {
        super::explain::hint(
            &self.kind,
            self.reason.as_ref(),
            self.weak.as_ref(),
            self.unit.as_ref(),
            self.committed.as_ref(),
        )
    }

    /// This error as the runtime reports a refused block: code, message, hint.
    pub(crate) fn diagnostic(&self) -> crate::fact::TypeDiagnostic {
        let message = self.message();
        crate::fact::TypeDiagnostic {
            code: self.kind.code().into(),
            message: match self.hint() {
                Some(hint) => format!("{message} ({hint})"),
                None => message,
            },
        }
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
                    mismatch(expected, actual).reported(&Reason::Head { name: name.clone() });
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
    fn reported_shape_failures_name_under_applied_builtins_only() {
        let producer = CompTy::pure(Ty::unit());
        let function = CompTy::arrows([Ty::int()], producer.clone());
        for (expected, actual) in [(&function, &producer), (&producer, &function)] {
            for pipeline in [false, true] {
                for builtin in [false, true] {
                    let context = builtin.then(|| UnderAppliedBuiltin {
                        name: "add".into(),
                        expected: 2,
                        got: 1,
                    });
                    let reason = if pipeline {
                        Reason::PipelineStageShape { builtin: context }
                    } else {
                        Reason::DiscardedValueShape { builtin: context }
                    };
                    let reported = TypeErrorKind::of_comps(expected, actual).reported(&reason);
                    if builtin {
                        assert!(matches!(reported, TypeErrorKind::BuiltinArity {
                            name, expected: 2, got: 1, list_last: false,
                        } if name == "add"));
                    } else {
                        assert!(matches!(reported, TypeErrorKind::CompTyMismatch { .. }));
                    }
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
            },
            Reason::PipelineStageShape {
                builtin: Some(UnderAppliedBuiltin {
                    name: "add".into(),
                    expected: 2,
                    got: 1,
                }),
            },
            Reason::DiscardedValueShape {
                builtin: Some(UnderAppliedBuiltin {
                    name: "add".into(),
                    expected: 2,
                    got: 1,
                }),
            },
            Reason::Call,
            Reason::Argument,
        ];
        for reason in reasons {
            let kept = mismatch(&Ty::int(), &Ty::string()).reported(&reason);
            assert!(matches!(kept, TypeErrorKind::TyMismatch { .. }));
            assert_eq!(
                kept.render_message(),
                "couldn't match type Integer with type String"
            );
            assert!(matches!(
                TypeErrorKind::CyclicType {
                    via: CycleVia::Applied
                }
                .reported(&reason),
                TypeErrorKind::CyclicType {
                    via: CycleVia::Applied
                }
            ));
            assert!(matches!(
                TypeErrorKind::of_comps(
                    &CompTy::pure(Ty::int()),
                    &CompTy::ret(Grade::Output, Ty::unit())
                )
                .reported(&reason),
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

    type Verdict<'a> = Option<(&'a [&'a str], &'a [&'a str])>;
    #[test]
    fn coverage_names_missing_arms_and_extra_arms_of_a_closed_row_only() {
        let arms = |tags: &[&str]| -> Vec<Label> {
            tags.iter().map(|t| Label::Case((*t).into())).collect()
        };
        let strings =
            |tags: &[&str]| -> Vec<String> { arms(tags).iter().map(Label::to_string).collect() };
        let cases: [(&[&str], bool, &[&str], Verdict); 6] = [
            (&["a", "b"], false, &["a", "b"], None),
            (&["a", "b"], false, &["a"], Some((&["b"], &[]))),
            (&["a"], false, &["a", "b"], Some((&[], &["b"]))),
            (&["a"], false, &["b", "c"], Some((&["a"], &["b", "c"]))),
            (&["a"], true, &["a", "b"], None),
            (&["a", "b"], true, &["a", "c"], Some((&["b"], &[]))),
        ];
        for (produced, open, arm_tags, expected) in cases {
            let got = match (TypeErrorKind::RowMissingField {
                label: "witness".into(),
            })
            .reported(&Reason::CaseCoverage {
                produced: arms(produced),
                open,
                arms: arms(arm_tags),
            }) {
                TypeErrorKind::CaseNotExhaustive { missing, extra } => Some((missing, extra)),
                TypeErrorKind::RowMissingField { .. } => None,
                other => panic!("not a coverage verdict: {other:?}"),
            };
            let want = expected.map(|(missing, extra)| (strings(missing), strings(extra)));
            assert_eq!(got, want, "{produced:?} ({open}) against {arm_tags:?}");
        }
    }
}
