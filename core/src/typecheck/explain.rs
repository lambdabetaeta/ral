//! Render structured type errors and their constraint provenance.

use super::error::{
    Argument, ArmTarget, Callee, Collection, Commitment, CycleVia, ExtraArgs, Join, ParamSlot,
    Reason, TypeError, TypeErrorKind, UnitCall, Unwritten,
};
use super::table::{Key, Table, Vocab};
use super::unify::WeakSource;
use crate::diagnostic::{self, Report};
use crate::fact::ErrorRecord;
use crate::source::Span;
use crate::syntax::parser::OPERATOR_COMPUTES;
use crate::syntax::quote::quote_label;
use crate::syntax::{ArithOp, BARE_WORD_IS_TEXT, BinaryOp, Name};
use crate::text::{code, indefinite, named, ordinal, plural, which};
use crate::ty::{
    CompIx, CompShape, Fields, GradeShape, Graph, Head, Ix, Kind, Label, Nodes, RefusedArg,
    TAG_PREFIX, Tail, Ty, TyNode, Typed as _, ValIx, ValShape, show,
};
use std::borrow::Cow;
use std::fmt::Write as _;

impl TypeErrorKind {
    /// The headline sentence for this error.
    ///
    /// For unoriented constraints, mention both types without treating
    /// unifier order as blame.
    pub fn render_message(&self) -> String {
        match self {
            Self::UndecidedExport {
                name,
                scheme,
                source,
            } => {
                let origin = match source {
                    WeakSource::Boundary { name, .. } => format!("`{name}`"),
                    WeakSource::Residual => "an earlier unit".into(),
                };
                format!(
                    "`{name}` is exported with the type {scheme}, whose shape {origin} left undecided, and no use in this file decides it, so nothing that loads the file could use `{name}`"
                )
            }
            Self::DelayedResidual { name, scheme } => format!(
                "`{name} : {scheme}` comes from an earlier unit, and its type still holds a shape that unit never decided, beneath a function or handle"
            ),
            Self::RecursiveRow => {
                "infinite row: a record's field list would refer back to itself".into()
            }
            Self::TypeTooDeep => "type nesting exceeds the supported depth".into(),
            Self::CyclicType { via } => format!(
                "this makes a type that contains itself without going through any data: \
                 here a function {}",
                match via {
                    CycleVia::Applied => "is applied to itself",
                    CycleVia::Argument => "takes itself as an argument",
                    CycleVia::Returns => "returns itself",
                }
            ),
            Self::TyMismatch { types } => {
                let [expected, actual] = shown(types);
                format!("couldn't match type {expected} with type {actual}")
            }
            Self::ReadAsUnit { name, .. } => format!(
                "{} must be `()` here, and only a `null` is `()`",
                name.as_ref().map_or_else(
                    || "the data read".to_string(),
                    |name| format!("`{name}` returns what it reads, but its result")
                )
            ),
            Self::KindMismatch { found, kind, .. } => {
                format!(
                    "this is {}, but {} is needed",
                    describe(head(found)),
                    needs(*kind)
                )
            }
            Self::CompTyMismatch { types } => fmt_comp_mismatch(types),
            Self::RowExtraField { label, .. } => match label {
                Label::Field(field) => format!("this record has no field named '{field}'"),
                tag @ Label::Case(_) => {
                    format!("this value cannot be the tag {}", code(&tag.to_string()))
                }
            },
            Self::RowMissingField { label } => match label {
                Label::Field(field) => format!("this record is missing a field named '{field}'"),
                tag @ Label::Case(_) => {
                    format!("this variant lacks the tag {}", code(&tag.to_string()))
                }
            },
            Self::UnknownKey { table, key } => unknown_key_message(table, key),
            Self::OptionsNotWritten {
                table,
                found: Unwritten::Nothing,
            } => format!(
                "this file writes none of `{}`'s options, so it restricts nothing",
                table.form
            ),
            Self::OptionsNotWritten { table, .. } => format!(
                "this file is read as `{}`'s options, so it must end in them, {}",
                table.form,
                code(&format!(
                    "return {}",
                    written_record(table.offered().first().copied(), "…")
                ))
            ),
            Self::TableNotWritten { key, first, .. } => format!(
                "`{key}` is a table: its keys are written where it is, as in `{key}: {}`",
                written_record(*first, "…")
            ),
            Self::OptionsMissing { form, missing } => {
                format!("`{form}` is missing required keys: {}", key_list(missing))
            }
            Self::CommandNotFunction { ty } => {
                let [ty] = shown(ty);
                format!("value of type {ty} cannot be used as a command head")
            }
            Self::CaseNotExhaustive { missing, extra } => fmt_case_exhaustiveness(missing, extra),
            Self::CaseOnNonVariant { ty } => {
                let [ty] = shown(ty);
                format!(
                    "`case` needs a variant value (something built with a backtick, like `` `ok 1 `` or `` `err msg ``), but this is a value of type {ty}"
                )
            }
            Self::ControlOperatorAsValue { name } => format!(
                "'{name}' is a control operator, not a value; it can only appear in command position"
            ),
            Self::HandlerNotFirstClass { name } => {
                format!("`{name}` is a handler entry, not a first-class value")
            }
            Self::BuiltinNotFirstClass { name } => {
                format!("`{name}` is a builtin command, not a first-class value")
            }
            Self::UnboundVariable { name, .. } => format!("undefined variable: ${name}"),
            Self::HeadBoundToValue { name, ty } => {
                format!(
                    "`{name}` is bound to {}, so it is not a program",
                    describe(head(ty))
                )
            }
            Self::ArgumentCount {
                callee,
                params,
                given,
                ..
            } => {
                let takes = match params.len() {
                    0 => "no argument".into(),
                    n => plural(n, "argument"),
                };
                format!(
                    "{callee} takes {takes},{} but this call gives it {}",
                    named(params).map_or_else(String::new, |names| format!(" {names},")),
                    count(*given)
                )
            }
            Self::BlockWaits { params } => format!("this block takes {}", parameters(params)),
            Self::DecoderTakesNoArgument { name } => {
                format!("`{name}` takes no argument: it reads the byte channel")
            }
            Self::SpreadIntoApplication { name, arity, .. } => crate::syntax::spread_refusal(
                &format!("`{name}` takes {}", plural(*arity, "argument")),
            ),
            // The refusal `shell::exec::command::check_argv` raises at the
            // spawn, one step earlier.
            Self::ExecArgNotText { command, ty, .. } => {
                let [ty] = shown(ty);
                RefusedArg::headline(command, ty)
            }
            Self::IndexOnLiteral { literal, key } => format!(
                "`[{key}]` reads from {literal} itself: an index attaches to the one word right before it"
            ),
            Self::DeadPipeEdge { feed } => {
                format!("the pipe writes into a stdin this `{feed}` replaces")
            }
        }
    }

    /// The bite-size pointer beside the source underline, next to the headline
    /// from [`render_message`](Self::render_message).  Both name one snapshot's
    /// variables in one order, so the `α` here is the `α` there.
    pub fn render_label(&self) -> String {
        match self {
            Self::UndecidedExport { .. } => "this export still has an undecided shape".into(),
            Self::DelayedResidual { .. } => {
                "this delayed shape was not decided in its defining unit".into()
            }
            Self::RecursiveRow => "the type loops back into itself here".into(),
            Self::TypeTooDeep => "the type nests too deeply here".into(),
            Self::CyclicType { .. } => "a type that contains itself".into(),
            Self::TyMismatch { types } => {
                let [expected, actual] = shown(types);
                format!("{expected} doesn't match {actual}")
            }
            Self::CompTyMismatch { .. } => "types disagree here".into(),
            Self::KindMismatch { found, .. } => describe(head(found)).into(),
            Self::ReadAsUnit { .. } => "wanted as `()` here".into(),
            Self::CommandNotFunction { ty } => {
                let [ty] = shown(ty);
                format!("{ty} cannot be invoked as a command")
            }
            Self::RowExtraField { label, .. } => match label {
                Label::Field(field) => format!("no field '{field}' in this record"),
                tag @ Label::Case(_) => format!("no tag {tag} here"),
            },
            Self::RowMissingField { label } => match label {
                Label::Field(field) => format!("this record needs field '{field}'"),
                tag @ Label::Case(_) => format!("no tag {} here", code(&tag.to_string())),
            },
            Self::UnknownKey { key, .. } => format!("no such key: '{key}'"),
            Self::OptionsNotWritten { found, .. } | Self::TableNotWritten { found, .. } => {
                found.label()
            }
            Self::OptionsMissing { missing, .. } => format!("missing: {}", key_list(missing)),
            Self::CaseNotExhaustive { missing, extra } => {
                match (missing.as_slice(), extra.as_slice()) {
                    ([only], []) => format!("no arm for {}", code(only)),
                    (some, []) => format!("no arm for {}", coded(some)),
                    ([], [only]) => format!("arm for {} that the value never produces", code(only)),
                    ([], some) => {
                        format!("arms for {} that the value never produces", coded(some))
                    }
                    _ => "case alternatives don't match the value".into(),
                }
            }
            Self::SpreadIntoApplication { .. } => "this spread has no argv to fill".into(),
            Self::ExecArgNotText { .. } => "an argument is a word, and this is not one".into(),
            Self::DeadPipeEdge { .. } => "this stage reads here, not from the pipe".into(),
            Self::CaseOnNonVariant { .. }
            | Self::ControlOperatorAsValue { .. }
            | Self::HandlerNotFirstClass { .. }
            | Self::BuiltinNotFirstClass { .. }
            | Self::DecoderTakesNoArgument { .. } => "here".into(),
            Self::ArgumentCount { params, given, .. } if *given >= params.len() => {
                "left over".into()
            }
            Self::ArgumentCount { params, given, .. } => {
                let are = if params.len() - given == 1 {
                    "is"
                } else {
                    "are"
                };
                format!("{} {are} missing", which(params, *given, "argument"))
            }
            Self::BlockWaits { params } => {
                format!("nothing is passed for {}", which(params, 0, "parameter"))
            }
            Self::UnboundVariable { .. } => "not defined".into(),
            Self::IndexOnLiteral { literal, .. } => {
                format!("this index belongs to {literal} alone")
            }
            Self::HeadBoundToValue { name, ty } => {
                format!("this `{name}` is {}", describe(head(ty)))
            }
        }
    }
}

impl TypeErrorKind {
    /// A related use.
    fn witness(&self) -> Option<(Span, String)> {
        let (witness, text) = match self {
            Self::UndecidedExport { source, .. } => return weak_witness(source),
            Self::ReadAsUnit { name, witness } => (
                witness,
                name.as_ref()
                    .map_or_else(|| "read here".into(), |name| format!("`{name}` reads here")),
            ),
            Self::KindMismatch { kind, witness, .. } => {
                (witness, format!("used as {} here", needs(*kind)))
            }
            _ => return None,
        };
        Some(((*witness)?, text))
    }
}

/// The types a diagnostic shows, as it prints them side by side.
fn shown<I: Copy + Into<Ix>, const N: usize>(types: &Graph<[I; N]>) -> [String; N] {
    show(types, types.root().map(Into::into))
}

/// Two types that clash, in words where their heads tell them apart, else as
/// written.
fn contrasted(nodes: &Nodes, sides: [ValIx; 2]) -> [String; 2] {
    let [a, b] = sides.map(|side| &nodes[side].shape);
    let alike = std::mem::discriminant(a) == std::mem::discriminant(b);
    // A type against a kind that admits its head has the fault within.
    let fits = |ty: &ValShape, kind: &ValShape| matches!((kind, ty.head()), (ValShape::Free { kind, .. }, Some(head)) if kind.admits(head));
    let [shown_a, shown_b] = show(nodes, sides.map(Ix::Val));
    [(a, b, shown_a), (b, a, shown_b)].map(|(one, other, shown)| {
        if alike || fits(one, other) {
            shown
        } else {
            describe(one).into()
        }
    })
}

/// The head of a single-type snapshot.
fn head(ty: &Graph<[ValIx; 1]>) -> &ValShape {
    let [root] = ty.root();
    &ty[root].shape
}

/// A phrase describing a value with this head.
fn describe(head: &ValShape) -> &'static str {
    match head {
        ValShape::Unit => "nothing (`()`)",
        ValShape::Bool => "a Bool",
        ValShape::Int => "an Int",
        ValShape::Float => "a Float",
        ValShape::String => "text (String)",
        ValShape::Bytes => "Bytes",
        ValShape::List(_) => "a list",
        ValShape::Map(_) => "a map",
        ValShape::Record(_) => "a record",
        ValShape::Variant(_) => "a tagged value",
        ValShape::Thunk(_) => "a block",
        ValShape::Handle(..) => "a handle",
        ValShape::Free { kind, .. } => needs(*kind),
    }
}

/// A phrase describing the kind constraint.
fn needs(kind: Kind) -> &'static str {
    match kind {
        Kind::Number => "a number",
        Kind::Numeric => "a number or its text",
        Kind::Scalar => "text, a number or a Bool",
        Kind::Nonunit | Kind::Data => "data",
        Kind::Any => "a value",
    }
}

const REDIRECT_OPERAND: &str = "a redirect's operand is the path of a file, or after `<<` the \
     text fed to standard input: text, a number or a Bool";

/// The help where a number met text, unless `reason` has a truer one.
fn numeral_hint(kind: &TypeErrorKind, reason: Option<&Reason>) -> Option<&'static str> {
    let reason = reason?;
    let (nodes, wanted, found) = value_sides(kind)?;
    let told = match (&nodes[wanted].shape, &nodes[found].shape) {
        (ValShape::Int | ValShape::Float, ValShape::String) => !matches!(reason, Reason::MapElem),
        (ValShape::String, ValShape::Int | ValShape::Float) => matches!(
            reason,
            Reason::ListElem
                | Reason::Operands(_)
                | Reason::Join { .. }
                | Reason::OptionField { .. }
                | Reason::Argument(_)
        ),
        _ => false,
    };
    let recursive = matches!(reason, Reason::Argument(argument) if argument.recursive);
    (told && !recursive).then_some(BARE_WORD_IS_TEXT)
}

/// Whether a list was wanted for the parameter.
fn wants_a_list(argument: &Argument) -> bool {
    let [wanted, _] = argument.types.root();
    matches!(argument.types[wanted].shape, ValShape::List(_))
}

/// The help for a kind refusal: what the operator asks of its operands, then
/// the rewrite, both read off the reason and the type that was found.
fn kind_hint(found: &ValShape, required: Kind, reason: Option<&Reason>) -> Option<String> {
    let lead = match reason {
        Some(Reason::Interpolation) => {
            Some("only text, numbers and `true`/`false` go into a string")
        }
        Some(Reason::RedirectOperand) => Some(REDIRECT_OPERAND),
        _ if required == Kind::Number && *found == ValShape::String => Some(BARE_WORD_IS_TEXT),
        _ => None,
    };
    let way = match (reason, found) {
        (
            Some(Reason::Operand {
                op: Some(BinaryOp::Arith(ArithOp::Add)),
                texts: true,
                ..
            }),
            _,
        ) => Some("to join text, interpolate: `\"$a$b\"`"),
        (
            Some(Reason::Operand {
                op: Some(BinaryOp::Compare(_)),
                ..
            }),
            ValShape::String,
        ) => Some("`sort-text` sorts a list of text"),
        (Some(Reason::Argument(argument)), _)
            if required == Kind::Number && wants_a_list(argument) =>
        {
            match found {
                ValShape::String => Some("`sort-text` sorts a list of text"),
                ValShape::List(_) | ValShape::Record(_) | ValShape::Map(_) => {
                    Some("to sort a list of these, give `sort-list-by` a key")
                }
                _ => None,
            }
        }
        (Some(Reason::Block { .. }), ValShape::String) if required == Kind::Number => {
            Some("`sort-text-by` sorts by a text key")
        }
        (Some(Reason::Interpolation), ValShape::List(_)) => {
            Some("join a list with `!{intercalate ', ' $xs}`")
        }
        (Some(Reason::Interpolation), ValShape::Record(_) | ValShape::Map(_)) => {
            Some("render it with `!{to-json $x}`")
        }
        (Some(Reason::Interpolation), ValShape::Unit) => {
            Some("`()` is nothing to print; to print the text, write `'()'`")
        }
        (Some(Reason::Interpolation), ValShape::Bytes) => {
            Some("decode it with `!{bytes-to-string $b}`, or render it with `str`")
        }
        (Some(Reason::RedirectOperand), ValShape::List(_)) => {
            Some("a redirect opens one file: pick its path, as in `< $paths[0]`")
        }
        (Some(Reason::RedirectOperand), ValShape::Record(_) | ValShape::Map(_)) => {
            Some("redirect to the field that holds the path, as in `< $r[path]`")
        }
        (Some(Reason::RedirectOperand), ValShape::Thunk(_)) => {
            Some("a block names no file: redirect to what it returns, as in `< !{…}`")
        }
        (Some(Reason::RedirectOperand), ValShape::Unit) => Some("`()` names no file"),
        (_, ValShape::Thunk(_)) if required.is_deep() => {
            Some("a block has no equality and no encoding: use what it computes, `!$f`")
        }
        (_, ValShape::Handle(..)) if required.is_deep() => {
            Some("a handle has no equality and no encoding: use what `await` gives")
        }
        _ => None,
    };
    match (lead, way) {
        (Some(lead), Some(way)) => Some(format!("{lead}; {way}")),
        (one, other) => one.or(other).map(str::to_string),
    }
}

/// Prose for a `CompTyMismatch`.  A command against a value producer is
/// named as such; two producers of one kind disagree in what they return;
/// `unify.rs` blames no component when the two heads differ in shape —
/// `Return` against `Fun`.
fn fmt_comp_mismatch(types: &Graph<[CompIx; 2]>) -> String {
    let [expected, actual] = types.root();
    match (types[expected].shape, types[actual].shape) {
        (CompShape::Return(g, expected), CompShape::Return(h, actual)) if g == h => {
            let [expected, actual] = show(types, [Ix::Val(expected), Ix::Val(actual)]);
            format!("couldn't match type {expected} with type {actual}")
        }
        (CompShape::Return(..), CompShape::Return(..)) => {
            let [expected, actual] = shown(types);
            format!("couldn't match type {expected} with type {actual}")
        }
        _ => {
            let [expected, actual] = shown(types);
            format!(
                "couldn't match type {expected} with type {actual}: one takes an argument, \
                 the other is ready to run"
            )
        }
    }
}

const fn is_free(grade: GradeShape) -> bool {
    matches!(grade, GradeShape::Free(_))
}

/// The two value types a mismatch is between, as `(expected, actual)`: a
/// value mismatch's own, or what two producers return whose grades agree.
fn value_sides(kind: &TypeErrorKind) -> Option<(&Nodes, ValIx, ValIx)> {
    match kind {
        TypeErrorKind::TyMismatch { types } => {
            let [expected, actual] = types.root();
            Some((types, expected, actual))
        }
        TypeErrorKind::CompTyMismatch { types } => {
            let [expected, actual] = types.root();
            match (types[expected].shape, types[actual].shape) {
                (CompShape::Return(g, expected), CompShape::Return(h, actual))
                    if g == h || is_free(g) || is_free(h) =>
                {
                    Some((types, expected, actual))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A command met a value producer: the value's head, and whether the command
/// was found where the value was demanded.
fn command_against_value(kind: &TypeErrorKind) -> Option<(&ValShape, bool)> {
    let TypeErrorKind::CompTyMismatch { types } = kind else {
        return None;
    };
    let [expected, actual] = types.root();
    match (types[expected].shape, types[actual].shape) {
        (CompShape::Return(grade, value), CompShape::Return(GradeShape::Output, _))
            if grade != GradeShape::Output =>
        {
            Some((&types[value].shape, true))
        }
        (CompShape::Return(GradeShape::Output, _), CompShape::Return(grade, value))
            if grade != GradeShape::Output =>
        {
            Some((&types[value].shape, false))
        }
        _ => None,
    }
}

impl Join {
    /// The form, and what its parts are called, one and several.
    const fn words(self) -> (&'static str, [&'static str; 2]) {
        match self {
            Self::If => ("an `if`", ["branch", "branches"]),
            Self::Case => ("a `case`", ["arm", "arms"]),
            Self::Try => ("a `try`", ["part", "parts"]),
            Self::Exits => ("an `exits`", ["part", "parts"]),
            Self::Chain => ("`?`", ["side", "sides"]),
            Self::And => ("`&&`", ["side", "sides"]),
            Self::Or => ("`||`", ["side", "sides"]),
        }
    }
}

/// How to have a command's output as the value, or the value as output, where
/// `kind` has one against the other.
fn grade_hint(kind: &TypeErrorKind, reason: Option<&Reason>) -> Option<String> {
    let (value, command_found) = command_against_value(kind)?;
    let any = match value {
        ValShape::String => true,
        ValShape::Free { kind, .. } => *kind != Kind::Number,
        _ => false,
    };
    match reason {
        Some(Reason::Join { .. }) => {
            let lead = "the command's output is not captured";
            let writer = match value {
                _ if any => {
                    return Some(format!(
                        "{lead}: return it, `return !{{…}}`, or write the text out with `echo`"
                    ));
                }
                ValShape::Bool => {
                    return Some("for a yes/no answer from a command, `passes { … }`".into());
                }
                ValShape::Thunk(_) | ValShape::Handle(..) => return None,
                ValShape::Int | ValShape::Float | ValShape::Free { .. } => "echo",
                _ => "to-json",
            };
            Some(format!(
                "{lead}: decode it, `return !{{… | from-json}}`, or write the value out with \
                 `{writer}`"
            ))
        }
        Some(Reason::Argument(_) | Reason::Block { .. }) => Some(match (command_found, value) {
            (true, ValShape::Unit) => "end it with `return ()` to let the output through".into(),
            (true, ValShape::Bool) => "for a yes/no answer, `passes { … }`".into(),
            (true, _) if any => {
                let through =
                    matches!(value, ValShape::Free { kind, .. } if kind.admits(Head::Unit));
                format!(
                    "return its output, `{{ |…| return !{{…}} }}`{}",
                    if through {
                        ", or end it with `return ()` to let the output through"
                    } else {
                        ""
                    }
                )
            }
            (true, _) => format!(
                "decode its output, `return !{{… | from-json}}`, or `return` {}",
                describe(value)
            ),
            (false, _) => "write it out: `echo …`, `to-json …`".into(),
        }),
        // Every other reason says what it demanded in its own words.
        _ => None,
    }
}

/// A phrase describing the result; a command produces output.
fn describe_producer(nodes: &Nodes, producer: CompIx) -> &'static str {
    match nodes[producer].shape {
        CompShape::Return(GradeShape::Output, _) => "its output, being a command",
        CompShape::Return(_, ty) => describe(&nodes[ty].shape),
        CompShape::Fun(..) | CompShape::Free { .. } => "something else",
    }
}

/// The hint for a value-producing arm in a command slot.
fn stands_in_hint(standing: &ArmTarget, kind: &TypeErrorKind) -> String {
    let TypeErrorKind::CompTyMismatch { types } = kind else {
        return "an arm produces what the head it stands in for produces".to_string();
    };
    let [_, actual] = types.root();
    let returned = describe_producer(types, actual);
    match standing {
        ArmTarget::Command(head) => format!(
            "an arm for `{head}` stands in for a command, so its value is its output; \
             this one returns {returned}: write it, `echo …`"
        ),
        ArmTarget::EveryCommand => format!(
            "the catch-all `handler:` stands in for every command in this block, so its \
             value is its output; this one returns {returned}: write it, `echo …`, or \
             handle specific names with `handlers: [:, deploy: {{ |args| … }}]`"
        ),
    }
}

const HANDLER_PARAM_HINT: &str = "a handler is invoked as a command, so its one parameter is \
     the argv: a list of strings. Write it `{ |args| … }` and read \
     `$args[0]`, or call the function directly, as in `!{$f 1}`";

impl Collection {
    fn key(self) -> &'static str {
        match self {
            Self::Handlers => "handlers",
            Self::Env => "env",
        }
    }

    /// A phrase naming the map's relation.
    fn relation(self) -> &'static str {
        match self {
            Self::Handlers => "command name to handler",
            Self::Env => "variable name to string",
        }
    }

    fn entry(self) -> &'static str {
        match self {
            Self::Handlers => "handler",
            Self::Env => "variable",
        }
    }

    /// One entry's label and value, as written.
    fn example(self) -> (&'static str, &'static str) {
        match self {
            Self::Handlers => ("ll", "{ |args| … }"),
            Self::Env => ("EDITOR", "'…'"),
        }
    }

    /// The hint for a clash within one entry.
    fn element_hint(self, kind: &TypeErrorKind) -> String {
        match self {
            Self::Handlers => match kind {
                TypeErrorKind::CompTyMismatch { types }
                    if matches!(types[types.root()[0]].shape, CompShape::Return(..)) =>
                {
                    format!(
                        "a handler stands in for a command, so its value is its output; this \
                         one returns {}: write it, `echo …`",
                        describe_producer(types, types.root()[1])
                    )
                }
                _ => HANDLER_PARAM_HINT.into(),
            },
            Self::Env => "an environment variable's value is a string: write it bare, `8080`, \
                          or convert it with `str`"
                .into(),
        }
    }
}

/// The hint for a map key: how to write the map where something else stands,
/// else its entry's.
fn collection_hint(collection: Collection, kind: &TypeErrorKind) -> String {
    let actual = match kind {
        TypeErrorKind::TyMismatch { types }
            if matches!(types[types.root()[0]].shape, ValShape::Map(_)) =>
        {
            Some(&types[types.root()[1]].shape)
        }
        _ => None,
    };
    let (key, relation) = (collection.key(), collection.relation());
    let (label, value) = collection.example();
    match actual {
        // A clash inside an entry is the entry's, whatever its shape.
        None | Some(ValShape::Map(_)) => collection.element_hint(kind),
        Some(ValShape::Record(fields)) => {
            let name = fields
                .labels
                .first()
                .map_or(Cow::Borrowed("name"), |(first, _)| quote_label(first, 0));
            format!(
                "`{key}:` is a map from {relation}, and `[{name}: …]` is a record: \
                 write `[:, {name}: {value}]`"
            )
        }
        Some(_) => format!(
            "`{key}:` is a map from {relation}; the empty one is `[:]`, and one {} is \
             `[:, {label}: {value}]`",
            collection.entry()
        ),
    }
}

fn option_field_hint(form: &str, key: &str) -> String {
    format!("{form} {key}: wrong value type")
}

/// The hint for a `` `key `` entry: a binding without its guard, else the whole.
fn keybinding_hint(kind: &TypeErrorKind) -> String {
    match kind {
        TypeErrorKind::RowMissingField {
            label: Label::Field(label),
        } if label.as_ref() == "guard" => {
            "every binding states its guard: `` `always `` claims its key \
             unconditionally, `` `when '<regex>' `` only where the regex matches left of the \
             cursor"
                .into()
        }
        _ => "a binding is `` `key [key: …, guard: `always, handler: { |press| … }] ``, its \
              handler returning what the session does next: `` [`run '…', `say '…', \
              `edit $press[line]] ``, or `[]` to leave the line as it was"
            .into(),
    }
}

/// The hint for handlers of one type, one returning `()` as a command and
/// another as a value: fixed grades do not join.
fn unit_grades_hint(sharers: &str, kind: &TypeErrorKind) -> Option<String> {
    matches!(command_against_value(kind), Some((ValShape::Unit, _))).then(|| {
        format!(
            "{sharers} share one type: here one handler returns `()` by running a command, \
             another returns a `()` whose grade a `let` fixed to a value, and fixed grades \
             do not join (SPEC §19.7). End the latter with `return ()`: a fresh `()` joins \
             either grade"
        )
    })
}

/// A total table written at its blanks, `…` for a key without one.
fn spelling(table: &Table) -> String {
    let fields = (table.keys.iter())
        .map(|key| format!("{}: {}", key.label, key.blank.unwrap_or("…")))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{fields}]")
}

/// The hint for `key:`, a list of `table`, or for an element, given something
/// else.
fn each_hint(key: &str, table: &Table, written: &str) -> String {
    format!(
        "`{key}:` is a list, each element a `{}`: write `[]` for none, or {written}",
        table.form,
    )
}

/// The hint for a clash of a total table's label set.  Which side lacks a
/// label is read off the table: the unifier's orientation is the call site's.
fn declared_hint(table: &Table, kind: &TypeErrorKind) -> String {
    let label = match kind {
        TypeErrorKind::RowExtraField {
            label: Label::Field(label),
            ..
        }
        | TypeErrorKind::RowMissingField {
            label: Label::Field(label),
        } => label.as_ref(),
        _ => {
            let record = format!("`{}` is a record, {}", table.form, code(&spelling(table)));
            return match kind {
                TypeErrorKind::TyMismatch { types }
                    if matches!(types[types.root()[1]].shape, ValShape::Thunk(_)) =>
                {
                    format!("{record}; a function to one is applied to its arguments: `!{{$f …}}`")
                }
                _ => record,
            };
        }
    };
    let form = table.form;
    match table.keys.iter().find(|key| key.label == label) {
        Some(Key {
            blank: Some(blank), ..
        }) => format!(
            "`{form}` needs `{label}`: write it at its default, {}",
            code(&format!("{label}: {blank}"))
        ),
        Some(_) => format!("`{form}` needs `{label}`"),
        None => {
            let offered = table.offered();
            match crate::text::near_names(label, offered.iter().copied(), 1)[..] {
                [near] => format!("`{form}` has no key `{label}`; did you mean `{near}`?"),
                _ => format!(
                    "`{form}` has no key `{label}`; it takes {}",
                    offered.join(", ")
                ),
            }
        }
    }
}

/// The hint for a value-producing non-final pipeline stage.
fn stage_writes_hint(stage: Option<&str>, next: Option<&str>, kind: &TypeErrorKind) -> String {
    let Some(stage) = stage else {
        return "a value in stage position writes nothing to the pipe: a stage feeds the \
                next by writing, so write it with `echo`, or put a command here"
            .to_string();
    };
    let returned = value_sides(kind).map_or("a value", |(nodes, expected, actual)| {
        describe(match &nodes[actual].shape {
            ValShape::Unit => &nodes[expected].shape,
            actual => actual,
        })
    });
    let reaches = next.map_or_else(|| "the next stage".to_string(), |next| format!("`{next}`"));
    format!(
        "a stage feeds the next by writing, and `{stage}` returns {returned} instead: \
         nothing reaches {reaches}. Did you mean `echo !{{{stage} …}} | {}`, or to bind it, \
         `let x = {stage} …`?",
        next.unwrap_or("…")
    )
}

fn fmt_case_exhaustiveness(missing: &[String], extra: &[String]) -> String {
    let missing = match missing {
        [] => None,
        [one] => Some(format!("no arm for {}", code(one))),
        many => Some(format!("no arms for {}", coded(many))),
    };
    let extra = match extra {
        [] => None,
        [one] => Some(format!(
            "an arm for {} but the value never produces it",
            code(one)
        )),
        many => Some(format!(
            "arms for {} but the value never produces them",
            coded(many)
        )),
    };
    match (missing, extra) {
        (None, extra) => format!("this `case` has {}", extra.unwrap_or_default()),
        (Some(missing), extra) => {
            let parts: Vec<_> = [Some(missing), extra].into_iter().flatten().collect();
            format!("case is not exhaustive: {}", parts.join("; "))
        }
    }
}

fn weak_witness(source: &WeakSource) -> Option<(Span, String)> {
    match source {
        WeakSource::Boundary { name, span } => {
            Some(((*span)?, format!("`{name}` left this shape undecided here")))
        }
        WeakSource::Residual => None,
    }
}

/// Explain which use in the unit fixed a weak variable's type and why the
/// type is shared across uses.
fn weak_note(source: &WeakSource) -> String {
    const SHARED: &str = "this type is shared by every use in its unit, and another use fixed it: ";
    match source {
        WeakSource::Boundary { name, .. } => format!(
            "{SHARED}what `{name}` reads has one type for the whole unit, and every value \
             it yields is checked against that type as it arrives. Write one function per \
             shape, or decode once and bind the result"
        ),
        WeakSource::Residual => format!(
            "{SHARED}data of a shape the program did not decide keeps its type across units. \
             Write one function per shape, or decode once and bind the result"
        ),
    }
}

impl TypeError {
    /// Spanless when `pos` is `None`.  Of what made the other side what it is,
    /// the first place in the same file that lies apart from the error's.
    pub fn report(&self) -> Report {
        let at = |(span, text)| diagnostic::Label {
            span: Some(span),
            text,
        };
        let Blame {
            headline,
            label,
            also,
        } = self.blame();
        let ran = (self.committed.as_ref())
            .map(|commitment| (commitment.at, "run here as returning a value".to_string()));
        let also = (also.into_iter())
            .chain(ran)
            .chain(self.weak.as_ref().and_then(weak_witness))
            .find(|(span, _)| {
                (self.pos).is_some_and(|pos| span.file == pos.file && !span.encloses(pos))
            });
        Report {
            code: self.kind.code(),
            message: headline,
            at: self.pos.map(|pos| at((pos, label))),
            also: also.map(at),
            hint: self.hint(),
        }
    }
}

/// Guidance, then weak-variable and `()` notes when applicable.  A clash
/// with a shape a binding decided by default is explained by that decision,
/// so its note replaces the guidance, which takes the decided shape as meant.
pub(super) fn hint(error: &TypeError) -> Option<String> {
    let kind = &error.kind;
    let lines: Vec<String> = (error.committed.as_ref())
        .and_then(|commitment| commitment_note(commitment, kind))
        .or_else(|| part_hint(error))
        .or_else(|| guidance(kind, error.reason.as_ref()))
        .into_iter()
        .chain(error.weak.as_ref().map(weak_note))
        .chain((error.unit.as_ref().filter(|_| concerns_unit(kind))).map(unit_note))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Whether a part that must be a producer is a function instead.
fn part_takes_argument(error: &TypeError) -> bool {
    matches!(error.kind, TypeErrorKind::BlockWaits { .. })
        || error.whole.as_ref().unwrap_or(&error.kind).is_arity_clash()
}

fn part_hint(error: &TypeError) -> Option<String> {
    let Some(Reason::Join { form, .. }) = error.reason else {
        return None;
    };
    let [_, outside] = form.producer_texts()?;
    part_takes_argument(error).then(|| outside.into())
}

/// `shape`, what the handler of `form` is, and, where `kind` finds that it
/// wants more, how to give it that.
fn handler_hint(form: Join, kind: &TypeErrorKind, shape: &str) -> Option<String> {
    let [_, outside] = form.producer_texts()?;
    let wants_more = matches!(kind, TypeErrorKind::CompTyMismatch { types }
    if matches!(
        types.root().map(|comp| types[comp].shape),
        [CompShape::Return(..), CompShape::Fun(..)]
    ));
    Some(if wants_more {
        format!("{shape}; this one wants more: {outside}")
    } else {
        shape.into()
    })
}

/// Why a shape clash follows from a binding's default, and the ways out.
fn commitment_note(commitment: &Commitment, kind: &TypeErrorKind) -> Option<String> {
    let function = match kind {
        TypeErrorKind::ArgumentCount { .. } => true,
        TypeErrorKind::CompTyMismatch { types } => {
            (types.root().into_iter()).any(|comp| matches!(types[comp].shape, CompShape::Fun(..)))
        }
        _ => return None,
    };
    let it = commitment.head.as_ref().map_or_else(
        || "this computation".to_string(),
        |head| format!("`{head}`"),
    );
    let lead = format!(
        "nothing before the marked binding said what {it} is, so the binding ran it as \
         returning a value and bound that value: a binding decides this once, from what \
         comes before it"
    );
    Some(if function {
        let bind = commitment.head.as_ref().map_or_else(
            || "bind it without running it".to_string(),
            |head| format!("bind it with `${head}` rather than running it"),
        );
        format!(
            "{lead}. Here it is called with an argument: if it is a function, {bind}, or move \
             this call above the binding"
        )
    } else {
        format!(
            "{lead}. Here it is a command: move a use that runs it as one above the binding, \
             and the binding will capture its output"
        )
    })
}

/// The ways out of a boundary's result having to be `()`.
fn unit_read_hint(name: Option<&str>, reason: Option<&Reason>) -> String {
    match (reason, name) {
        (Some(Reason::PipelineStageWrites { .. }), Some("env")) => {
            "ral's `env` returns a record and writes nothing: `^env | …` runs the program of that \
             name, and `let e = env` binds the record"
                .into()
        }
        (Some(Reason::PipelineStageWrites { .. }), Some(name)) => format!(
            "a stage feeds the next by writing, and `{name}` writes nothing: bind its value and \
             use it, or drop `{name}` if the next stage can read the bytes as they are"
        ),
        (Some(Reason::PipelineStageWrites { .. }), None) => {
            "a stage feeds the next by writing, and a value writes nothing: write it with an \
             encoder, as in `to-json $x | …`"
                .into()
        }
        (Some(Reason::Join { .. }), Some(name)) => format!(
            "the arms give one result, and one of them returns `()`: let it return a value of the \
             shape you expect from `{name}`, or end it in `fail`; to drop what `{name}` reads, \
             write `let _ = {name} …`"
        ),
        (Some(Reason::Join { .. }), None) => {
            "the arms give one result, and one of them returns `()`: let it return a value of the \
             shape you expect of the data, or end it in `fail`"
                .into()
        }
        (_, Some(name)) => format!(
            "to drop what `{name}` reads, write `let _ = {name} …`; to keep it, use it where a \
             value is wanted"
        ),
        (_, None) => "use what was read where a value is wanted".into(),
    }
}

/// Whether an error is about `()` being used as something.
fn concerns_unit(kind: &TypeErrorKind) -> bool {
    match kind {
        TypeErrorKind::KindMismatch { found, .. } => *head(found) == ValShape::Unit,
        TypeErrorKind::TyMismatch { types } => {
            (types.root().into_iter()).any(|v| types[v].shape == ValShape::Unit)
        }
        TypeErrorKind::ExecArgNotText { refused, .. } => *refused == RefusedArg::Unit,
        _ => false,
    }
}

/// Why a name is `()`: the `let` that bound it took what a call returns.
fn unit_note(call: &UnitCall) -> String {
    let UnitCall { name, callee } = call;
    format!(
        "`${name}` is `()`: `let {name} = {callee} …` binds what the call returns, and \
         it returns `()`. If `{callee}` prints what you want, capture it: \
         `let {name} = {callee} … | from-line`"
    )
}

/// Guidance by error kind or the [`Reason`] for the failed constraint.
fn guidance(kind: &TypeErrorKind, reason: Option<&Reason>) -> Option<String> {
    // Before the kind hints: a number after `^` is no text to quote.
    if matches!(reason, Some(Reason::ProgramName)) {
        return Some(
            "`^` runs the program that a text names; a function is applied without it, `$f …`"
                .into(),
        );
    }
    if let TypeErrorKind::KindMismatch {
        found,
        kind: required,
        ..
    } = kind
    {
        return reason
            .and_then(|reason| read_hint(kind, reason))
            .or_else(|| kind_hint(head(found), *required, reason));
    }
    if let TypeErrorKind::ReadAsUnit { name, .. } = kind {
        return Some(unit_read_hint(name.as_deref(), reason));
    }
    // Before a kind's own hint: what was given is a stated failure's text, or a caught record.
    if matches!(reason, Some(Reason::StatedFailure)) {
        return Some(
            "`fail` takes the failure's status, 1 to 255, and its message, as in \
             `fail [status: 1, message: 'no such host']`; `raise $e` raises a caught \
             error record again"
                .into(),
        );
    }
    if let Some(hint) = numeral_hint(kind, reason) {
        return Some(hint.into());
    }
    // Before the grade and shape hints, which say nothing of `!`.
    if let Some(Reason::Join {
        form: Join::Try | Join::Exits | Join::Chain,
        ..
    }) = reason
        && let Some(hint) = unforced_hint(kind)
    {
        return Some(hint);
    }
    // Before the kind's own "available:" hint, which lists the unifier's side.
    if let Some(Reason::Declared(table)) = reason
        && matches!(
            kind,
            TypeErrorKind::RowExtraField { .. } | TypeErrorKind::RowMissingField { .. }
        )
    {
        return Some(declared_hint(table, kind));
    }
    if let Some(Reason::Vocabulary(vocab)) = reason {
        match kind {
            // The message lists the tags, so the row hint would say it twice.
            TypeErrorKind::RowExtraField {
                label: Label::Case(tag),
                ..
            } => return vocab.miss(tag),
            TypeErrorKind::TyMismatch { types } => {
                if let Some(hint) = vocab_mismatch(vocab, types) {
                    return Some(hint);
                }
            }
            // A tag is a value, so a computation clash is inside a payload.
            TypeErrorKind::CompTyMismatch { .. } => return Some(vocab.payload.to_string()),
            _ => {}
        }
    }
    let from_kind = match kind {
        // The headline says what must run.
        TypeErrorKind::BlockWaits { .. } => {
            return matches!(reason?, Reason::PipelineStageShape).then(|| STAGE_INPUT.into());
        }
        TypeErrorKind::DelayedResidual { name, .. } => Some(format!(
            "a shape is decided in the unit that uses it: define `{name}` in this unit, or have it return text and decode where the shape is used"
        )),
        TypeErrorKind::UndecidedExport { .. } => Some(
            "a shape is decided in the unit that uses it: use it here at the type you mean, or have it give the text and decode that where the shape is used".into(),
        ),
        TypeErrorKind::TypeTooDeep => Some(
            "reduce the type's nesting; composing functions that repeatedly wrap their input can exceed the supported depth".into(),
        ),
        TypeErrorKind::CommandNotFunction { .. } | TypeErrorKind::HeadBoundToValue { .. }
            if matches!(reason, Some(Reason::Head { operator: true, .. })) =>
        {
            Some(format!(
                "{OPERATOR_COMPUTES}: write the whole computation inside it, as in `$[$n + 1]`"
            ))
        }
        TypeErrorKind::CommandNotFunction { ty } if *head(ty) == ValShape::String => {
            Some("this is text; to run the program it names, put `^` before it".into())
        }
        TypeErrorKind::CommandNotFunction { .. } => Some(
            "a command head must be a function or a thunk; \
             a value here is data, not something you can invoke: pass it \
             as an argument, or wrap it in a function instead"
                .to_string(),
        ),
        TypeErrorKind::CyclicType { .. } => Some(
            "ral allows a recursive type only through a list, map, record or variant \
             (a stream, a tree). Did you forget an argument?"
                .to_string(),
        ),
        TypeErrorKind::OptionsNotWritten { table, found } => {
            Some(options_not_written_hint(table, found))
        }
        TypeErrorKind::UnknownKey { table, key } if table.form == "rc" && key == "plugins" => {
            Some("plugins are listed in `plugins.ral`, beside the rc".into())
        }
        TypeErrorKind::OptionsMissing { missing, .. } => {
            let defaults: Option<Vec<_>> = missing
                .iter()
                .map(|(key, blank)| blank.map(|blank| format!("{key}: {blank}")))
                .collect();
            defaults.map(|defaults| {
                format!("write them at their defaults, {}", code(&defaults.join(", ")))
            })
        }
        TypeErrorKind::ControlOperatorAsValue { name } => Some(format!(
            "did you mean to invoke `{name}` as a command (e.g. `{name} ...`)?"
        )),
        TypeErrorKind::HandlerNotFirstClass { .. } => Some(
            "handlers stand in for commands; use command position to invoke them"
                .to_string(),
        ),
        TypeErrorKind::BuiltinNotFirstClass { name } => {
            Some(format!("did you mean to invoke `{name} ...` in command position?"))
        }
        TypeErrorKind::UnboundVariable {
            name,
            suggestions,
            boundary,
            parenthesised,
        } => Some(match boundary {
            Some(prefix) if !parenthesised => hyphen_boundary_hint(prefix),
            _ => unbound_variable_hint(name, suggestions, *parenthesised),
        }),
        TypeErrorKind::HeadBoundToValue { name, ty } if *head(ty) == ValShape::String => {
            Some(format!(
                "`${name}` is the value; `^${name}` runs the program it names, \
                 `^{name}` the command `{name}`"
            ))
        }
        TypeErrorKind::HeadBoundToValue { name, .. } => Some(format!(
            "`${name}` is the value; if you meant a command named `{name}`, `^{name}` runs it"
        )),
        TypeErrorKind::ArgumentCount {
            callee,
            params,
            spent,
            ..
        } => match (spent, reason) {
            (Some(ExtraArgs { list: true, .. }), _) => Some(format!(
                "the last of {callee}'s {} is a list: write the arguments from the {} on as one \
                 list, `[a, b]`",
                plural(params.len(), "argument"),
                ordinal(params.len())
            )),
            (Some(ExtraArgs { by, gives, .. }), _) => Some(format!(
                "an argument left over goes to the block a function returns, and {by} {}",
                (gives.as_ref()).map_or_else(
                    || "never returns".into(),
                    |gives| producing(gives, gives.root()[0])
                )
            )),
            (_, reason) => reason.map(short_hint),
        },
        TypeErrorKind::SpreadIntoApplication {
            name,
            arity,
            list_last: true,
        } => Some(format!(
            "the last of `{name}`'s {} is a list: spread inside it, `[...$xs]`",
            plural(*arity, "argument")
        )),
        TypeErrorKind::SpreadIntoApplication { name, arity: 1, .. } => Some(format!(
            "pass the element itself, as in `{name} $xs[0]`, or spread into a command"
        )),
        TypeErrorKind::SpreadIntoApplication { name, arity, .. } => Some(format!(
            "pass the {} one at a time, as in `{name} $xs[0] $xs[1]`, \
             or spread into a command",
            plural(*arity, "argument")
        )),
        TypeErrorKind::DecoderTakesNoArgument { .. } => Some(
            "to decode a value in hand, pipe it through the matching encoder: \
             `to-string $x | from-json`"
                .to_string(),
        ),
        // Phrased as the runtime phrases its own missing-key hint, so a reader
        // meeting the two errors meets one language.
        TypeErrorKind::RowExtraField { label, known }
            if !known.is_empty() && !matches!(reason, Some(Reason::RecordUpdate { .. })) => {
            Some(match label {
                Label::Field(_) => format!(
                    "available: {}; did you mean one of those?",
                    known.join(", ")
                ),
                Label::Case(tag) => {
                    let all = coded(known);
                    match near_tags(tag, known)[..] {
                        [near] => format!("available tags: {all}; did you mean {}?", code(near)),
                        _ => format!("available tags: {all}"),
                    }
                }
            })
        }
        TypeErrorKind::TableNotWritten { key, first, .. } => Some(format!(
            "write here the keys that the value holds and compute only their values, as `{key}: {}` does",
            written_record(*first, "$v")
        )),
        // The remedy is the shape's own, and the shape's own is where the
        // spawn-time refusal reads it too.
        TypeErrorKind::ExecArgNotText {
            command, refused, handled, ..
        } => {
            let mut hint = refused.remedy(command);
            if *handled {
                write!(
                    hint,
                    " `{command}` has a handler here, but a handler stands in for the command \
                     `{command}`, which takes only text: pass text, spread a list with \
                     `...$xs`, or bind `{command}` as a function."
                )
                .expect("writing to a string cannot fail");
            }
            Some(hint)
        }
        TypeErrorKind::IndexOnLiteral { literal, key } => Some(format!(
            "did you mean to index what a command returns? Force the command first, \
             then index its result: `!{{… {literal}}}[{key}]`"
        )),
        TypeErrorKind::CaseNotExhaustive { missing, .. } if !missing.is_empty() => Some(format!(
            "add an arm for {}, or end the arms with {}, which receives every other tag",
            coded(missing),
            code("_: { |other| … }")
        )),
        TypeErrorKind::CaseOnNonVariant { .. } => {
            Some(format!(
                "construct the value with a tag ({}) before scrutinising it",
                code("`name payload")
            ))
        }
        // Both remedies keep every command the program already names: one drops
        // the pipe, the other keeps the producer and gives it somewhere to run.
        TypeErrorKind::DeadPipeEdge { .. } => Some(
            "drop the pipe, or run the stage's producer as its own statement \
             (`spawn` it, if the two were meant to run at once)?"
                .to_string(),
        ),
        _ => None,
    };
    if from_kind.is_some() {
        return from_kind;
    }
    if let Some(hint) = grade_hint(kind, reason) {
        return Some(hint);
    }
    if !matches!(
        reason,
        Some(
            Reason::HandlerParams(_)
                | Reason::Argument(_)
                | Reason::Block { .. }
                | Reason::TryHandler
                | Reason::ExitsHandler
        )
    ) && let Some(hint) = uncurried_hint(kind)
    {
        return Some(hint);
    }
    if reason.is_some_and(meets_as_peers)
        && let Some(shape) = shape_hint(kind)
    {
        return Some(shape);
    }

    match reason? {
        Reason::IfArm => Some(
            "an `if` arm is a block, as in `if $c { … } else { … }`, or a name holding one"
                .to_string(),
        ),
        Reason::ListPattern => Some(
            "the pattern `[a, b, ...]` only destructures a list: \
             the value being bound has to be a list of the same shape"
                .to_string(),
        ),
        Reason::RecordPattern => Some(
            "the pattern `[key: name, ...]` only destructures a \
             record: the value being bound has to be a record \
             with at least the named fields"
                .to_string(),
        ),
        Reason::Argument(argument) => sent_hint(argument).or_else(|| argument_hint(kind)),
        Reason::Block { .. } => (kind.is_arity_clash() && uncurried_hint(kind).is_some())
            .then(|| BLOCK_TYPE.to_string())
            .or_else(|| argument_hint(kind)),
        Reason::NotOperand => Some(
            "`not` flips a Bool: its operand has to be a Bool (`true` / `false` or a comparison)"
                .to_string(),
        ),
        Reason::MapKey => Some("map keys must be Strings: convert with `str`".to_string()),
        Reason::ListSpread => list_spread_shape_hint(kind).or_else(|| {
            Some(
                "a `...x` spread copies the elements of a \
                 list into this position, so the value \
                 after `...` must itself be a list"
                    .to_string(),
            )
        }),
        r @ (Reason::MapIndexKey
        | Reason::RecordFieldRead
        | Reason::MapKeyRead
        | Reason::ListPositionRead) => read_hint(kind, r),
        Reason::CaseArmHandler => Some(
            "an arm that names its handler runs that handler on the payload, \
             so the name must stand for a function of one argument: to hand \
             a value back instead, write the arm out, as in \
             `ok: { |_| return 5 }"
                .to_string(),
        ),
        Reason::CaseRestHandler => Some(
            "a `_:` arm that names its handler runs it on the variant itself, not on a \
             payload, so the name must stand for a function of that one argument: to do \
             something else, write the arm out, as in `_: { |_| return 5 }`"
                .to_string(),
        ),
        Reason::ForceOperand => Some(
            "the `!` operator runs a block: its operand must be a \
             block value (something built with `{ ... }`), not data"
                .to_string(),
        ),
        Reason::IfCond => Some(
            "the condition of an `if` must be a Bool: either `true`/`false` \
             or an expression that produces one (e.g. `$[$x == 1]`)"
                .to_string(),
        ),
        Reason::StandsIn(standing) => Some(stands_in_hint(standing, kind)),
        Reason::PipelineStageWrites { stage, next } => {
            Some(stage_writes_hint(stage.as_deref(), next.as_deref(), kind))
        }
        Reason::OptionField { form, key } => Some(option_field_hint(form, key)),
        Reason::Collection(collection) => Some(collection_hint(*collection, kind)),
        Reason::Keybinding => Some(keybinding_hint(kind)),
        Reason::Payload(vocab) => Some(
            unit_grades_hint("an event's handlers, across every listed plugin,", kind)
                .unwrap_or_else(|| vocab.payload.to_string()),
        ),
        Reason::Declared(table) => Some(declared_hint(table, kind)),
        Reason::Each {
            key,
            table,
            written,
        } => Some(each_hint(key, table, written)),
        Reason::HandlerArm => Some(
            "a handler installed under a name stands in for that command, so it is a block \
             the call runs: `[handlers: [:, deploy: { |args| … }]]`, or a name bound to one"
                .to_string(),
        ),
        Reason::ListElem => Some(
            "a list holds one type, and this element's differs from its neighbours': \
             to keep different things side by side, write a record, as in \
             `[name: $n, status: $s]`; for alternatives, tag each element and `case` \
             on it downstream"
                .to_string(),
        ),
        Reason::MapElem => Some(
            "a map's values share one type, and these differ: make them agree (a \
             bare `5` is text, `$[5]` a number, and `str $n` makes text of one); where a record is accepted instead and the \
             keys are names, write them as labels (`[a: $[1], b: two]`): a record's \
             fields each keep their own type"
                .to_string(),
        ),
        Reason::RecordUpdate { base } => Some(record_update_hint(base.as_deref(), kind)),
        Reason::MapSpread => Some(
            "a `...x` spread inside a map literal (one with a computed key or a `[:,` \
             opener) copies another map's entries into it, so the value after `...` must \
             itself be a map: a record's fields are reached by name, so spread it into \
             a record literal (`[...$r, k: v]`) instead"
                .to_string(),
        ),
        Reason::ScopeBody => Some(
            "`within`, `grant`, `try`, `exits`, `audit`, `spawn` and `gather` run a body block; \
             `guard` runs an acquire block first: that operand must be a block value \
             (something built with `{ ... }`), not data"
                .to_string(),
        ),
        Reason::SpawnTitle => {
            Some("a spawn's title is a String naming the work to people".to_string())
        }
        Reason::TryHandler => handler_hint(
            Join::Try,
            kind,
            "a `try` handler is given the error the body raised, so it has to be a \
             block of one argument: `try { … } { |e| … }`",
        ),
        Reason::ExitCodes => Some(
            "`exits` first takes the list of statuses that it catches: \
             `exits [1, 2] { … } { |n| … }`"
                .to_string(),
        ),
        Reason::ExitsHandler => handler_hint(
            Join::Exits,
            kind,
            "an `exits` handler is given the status that the body ended with, an Int, so \
             it has to be a block of one argument: `exits [1, 2] { … } { |n| … }`",
        ),
        Reason::GuardBody => Some(
            "a `guard` body is given the acquired resource, so it is a block of one \
             argument that produces a result: `guard { temp-dir } { |t| … } { |t end| … }`"
                .to_string(),
        ),
        Reason::GuardRelease => Some(
            "a `guard` release is given the resource and how the body ended, so it is a \
             block of two arguments that produces a discarded value: \
             `guard { temp-dir } { |t| … } { |t end| … }`"
                .to_string(),
        ),
        Reason::PipelineStageShape => Some(STAGE_INPUT.into()),
        Reason::ReturnShape | Reason::DiscardedValueShape | Reason::ElselessBody => reason?.runs(),
        Reason::HandlerParams(standing) => Some(match standing {
            ArmTarget::Command(_) => HANDLER_PARAM_HINT.into(),
            ArmTarget::EveryCommand => {
                "the catch-all stands in for every command, so its two parameters are the \
                 name and the argv: write `{ |name args| … }`"
                    .to_string()
            }
        }),
        Reason::RedirectOperand => Some(REDIRECT_OPERAND.into()),
        // These constraints cannot fail on user input, already have a complete
        // diagnosis, or apply only to checker-inserted nodes.
        Reason::StatedFailure
        | Reason::Head { .. }
        | Reason::CaseScrutinee
        | Reason::CaseCoverage { .. }
        | Reason::CaseArm
        | Reason::Interpolation
        | Reason::Vocabulary(_)
        | Reason::Capture
        // The headline and the labels say it all.
        | Reason::Join { .. }
        | Reason::LetRecSelf { .. }
        | Reason::Operand { .. }
        | Reason::Operands(_)
        // A clash of the kind these words, `ArgumentCount`, has its own help.
        | Reason::Call
        | Reason::ProgramName
        | Reason::RedirectShape(_) => None,
    }
}

/// A function against a computation that returns one: either is wrapped as the other.
fn uncurried_hint(kind: &TypeErrorKind) -> Option<String> {
    let TypeErrorKind::CompTyMismatch { types } = kind else {
        return None;
    };
    let function = |side: CompIx| matches!(types[side].shape, CompShape::Fun(..));
    let returns_function = |side: CompIx| match types[side].shape {
        CompShape::Return(_, ty) => {
            matches!(types[ty].shape, ValShape::Thunk(body) if function(body))
        }
        _ => false,
    };
    let [a, b] = types.root();
    ((function(a) && returns_function(b)) || (function(b) && returns_function(a))).then(|| {
        "one is a function here and the other returns a block that is one, as `{ |a b| … }` and \
         `{ |a| return { |b| … } }` differ: write both the same way, or wrap the one that \
         returns a block, with all the arguments it takes, as in `{ |a b| f $a $b }`"
            .to_string()
    })
}

/// A spread updates the fields its record has and adds none, so a label the
/// record lacks gets the misspelling or the three idioms; any other failure
/// is a spread of something that is no record.
fn record_update_hint(base: Option<&str>, kind: &TypeErrorKind) -> String {
    let TypeErrorKind::RowExtraField { label, known } = kind else {
        return "a `...x` spread inside a record literal updates another record's fields, \
                so the value after `...` must itself be a record: a map's keys are data, \
                not labels, so a map has no fields to update"
            .to_string();
    };
    let label = label.name();
    let subject = base.map_or_else(|| "this record".to_string(), |b| format!("`${b}`"));
    let lead = format!(
        "{subject} has no field `{label}` to update: a spread replaces fields its record already has"
    );
    if let [near] = crate::text::near_names(label, known.iter().map(String::as_str), 1)[..] {
        return format!("{lead} (did you mean `{near}`?)");
    }
    let r = base.unwrap_or("r");
    format!(
        "{lead}; to carry a new field, give the record the field from the start, \
         nest it (`[{r}: ${r}, total: …]`), or make `${r}` a map (`[:, ...${r}, total: …]`)"
    )
}

/// Diagnose list syntax `[...x]` around a record or map, in either order
/// of the mismatch.
fn list_spread_shape_hint(kind: &TypeErrorKind) -> Option<String> {
    let TypeErrorKind::TyMismatch { types } = kind else {
        return None;
    };
    let keyed = |v: ValIx| matches!(types[v].shape, ValShape::Record(_) | ValShape::Map(_));
    types.root().into_iter().any(keyed).then(|| {
        "this is a list literal, and `...` here copies list elements: a record \
         update is written as a record literal (`[...$a, port: 1]`), a map merge as \
         `union $a $b`"
            .to_string()
    })
}

/// An argument of a familiar shape where its neighbour was wanted: text, a map
/// or a record for a list, or a record for one of its `String` fields. Which side
/// lands in `expected` is an accident of the call site, so both orders are checked.
fn argument_hint(kind: &TypeErrorKind) -> Option<String> {
    let (nodes, expected, actual) = value_sides(kind)?;
    [(expected, actual), (actual, expected)]
        .into_iter()
        .find_map(
            |(wanted, found)| match (&nodes[wanted].shape, &nodes[found].shape) {
                (ValShape::List(_), ValShape::String) => Some(
                    "a String is not a list: `chars $s` is the list of its characters, so \
                 `length !{chars $s}` counts them; `slice $s $[0] $[80]` cuts text, `lines $s` \
                 splits it into a list, and `$s == ''` tests for empty text; a list is cut \
                 with `take`/`drop`, and strings join by interpolation, `\"$a$b\"`, or \
                 `intercalate '' $xs`"
                        .to_string(),
                ),
                (ValShape::List(_), ValShape::Map(_)) => Some(
                    "a map is not a list: `keys $m`, `values $m` and `entries $m` are lists; \
                 `length !{keys $m}` counts its entries and `is-empty !{keys $m}` tests for none"
                        .to_string(),
                ),
                (ValShape::List(_), ValShape::Record(fields)) => {
                    let lists: Vec<_> = (fields.unique_labels().into_iter())
                        .filter(|(_, ty)| matches!(nodes[ty.item].shape, ValShape::List(_)))
                        .map(|(name, _)| format!("`$x[{name}]`"))
                        .collect();
                    let hint = "a record is not a list: it has named fields, not ordered elements";
                    Some(match lists[..] {
                        [] => hint.to_string(),
                        _ => format!("{hint}; did you mean {}?", lists.join(" or ")),
                    })
                }
                (ValShape::Unit, ValShape::Bool) => Some(
                    "a Bool is an answer already, and `()` is none: use what returns a Bool as \
                     it is, ask a command yes or no with `passes { … }`, and end a block whose \
                     value nobody needs with `return ()`"
                        .to_string(),
                ),
                (ValShape::Record(fields), ValShape::String) => {
                    let (text, _) = (fields.unique_labels().into_iter())
                        .find(|(_, ty)| nodes[ty.item].shape == ValShape::String)?;
                    Some(format!(
                        "this is a record {}: did you mean one of its fields, \
                     as in `$x[{text}]`?",
                        available_fields(fields)?
                    ))
                }
                _ => None,
            },
        )
}

/// Renders the labels of a record's known fields as `(available: a, b)`; an open row's tail is not listed.
fn available_fields(fields: &Fields) -> Option<String> {
    let names = fields.unique_names();
    (!names.is_empty()).then(|| format!("(available: {})", names.join(", ")))
}

/// Reasons where two types meet on equal footing, so a hint read off
/// their shapes beats the reason's own sentence.
fn meets_as_peers(reason: &Reason) -> bool {
    matches!(
        reason,
        Reason::Argument(_) | Reason::Block { .. } | Reason::Join { .. }
    )
}

/// A block met something else among the outcomes of `?` or `try`, which run
/// no block for having been written there (SPEC §8.4).
fn unforced_hint(kind: &TypeErrorKind) -> Option<String> {
    let block = |shape: &ValShape| matches!(shape, ValShape::Thunk(_));
    let met = if let Some((value, _)) = command_against_value(kind) {
        block(value)
    } else {
        let (nodes, expected, actual) = value_sides(kind)?;
        block(&nodes[expected].shape) != block(&nodes[actual].shape)
    };
    met.then(|| {
        "a block is a value, and it is not run: force it, as in `cmd ? !{ echo b }` or \
         `cmd ? !$b`; a single command needs no braces, `cmd ? echo b`"
            .into()
    })
}

/// Shape-specific help for a value mismatch, checking both orders.
fn shape_hint(kind: &TypeErrorKind) -> Option<String> {
    let (nodes, expected, actual) = value_sides(kind)?;
    let sides = [&nodes[expected].shape, &nodes[actual].shape];
    let either = |is: fn(&ValShape) -> bool| sides.into_iter().any(is);
    let differ = |is: fn(&ValShape) -> bool| is(sides[0]) != is(sides[1]);
    if either(|s| matches!(s, ValShape::Record(_))) && either(|s| matches!(s, ValShape::Map(_))) {
        return Some(
            "a record and a map are different types over the same pairs: a record's fields \
             are reached by name (`$r[a]`), while a map's keys are data; if these keys are \
             data, build a map: `[$k: v]`, `[:, a: 1, b: 2]` for keys written out, and \
             `[:]` for the empty one"
                .to_string(),
        );
    }
    if differ(|s| matches!(s, ValShape::Variant(_))) {
        return Some(
            "one of these is a tagged value (something built with a backtick, like \
             `` `ok 1 ``) and the other is not: tag the plain one, or take the tagged \
             one apart with `case` first"
                .to_string(),
        );
    }
    let error_record = ErrorRecord::ty();
    if [expected, actual]
        .into_iter()
        .any(|side| is_declared(nodes, side, &error_record))
    {
        return Some(
            "one side is an error record, the record `try` hands its handler, and the \
             other is not: `raise $e` re-raises it, and `$e[message]` is its text"
                .to_string(),
        );
    }
    byte_writer_hint(sides)
}

/// Whether `found` is the closed declared type `declared`, a record's fields
/// in any order.
fn is_declared(nodes: &Nodes, found: ValIx, declared: &Ty) -> bool {
    match (&nodes[found].shape, declared.node()) {
        (ValShape::Unit, TyNode::Unit)
        | (ValShape::Bytes, TyNode::Bytes)
        | (ValShape::Bool, TyNode::Bool)
        | (ValShape::Int, TyNode::Int)
        | (ValShape::Float, TyNode::Float)
        | (ValShape::String, TyNode::String) => true,
        (ValShape::List(found), TyNode::List(declared))
        | (ValShape::Map(found), TyNode::Map(declared)) => is_declared(nodes, *found, declared),
        (ValShape::Record(found), TyNode::Record(row))
        | (ValShape::Variant(found), TyNode::Variant(row)) => {
            found.tail.item == Tail::Closed
                && !row.is_open()
                && found.unique_names().len() == row.fields().count()
                && row.fields().all(|(label, declared)| {
                    (found.labels.iter()).any(|(name, payload)| {
                        name == label.name() && is_declared(nodes, payload.item, declared)
                    })
                })
        }
        _ => false,
    }
}

/// A read refusal, by its written key and the head found.
fn read_hint(kind: &TypeErrorKind, reason: &Reason) -> Option<String> {
    let accepts: fn(&ValShape) -> bool = match reason {
        Reason::RecordFieldRead => |head| matches!(head, ValShape::Record(_)),
        Reason::ListPositionRead => |head| matches!(head, ValShape::List(_)),
        Reason::MapKeyRead => |head| matches!(head, ValShape::Map(_)),
        Reason::MapIndexKey => |head| matches!(head, ValShape::String),
        _ => return None,
    };
    let found = match kind {
        TypeErrorKind::TyMismatch { types } => (types.root().into_iter())
            .map(|v| &types[v].shape)
            .find(|head| !accepts(head))?,
        TypeErrorKind::KindMismatch { found, .. } => head(found),
        _ => return None,
    };
    Some(
        match (reason, found) {
            (Reason::RecordFieldRead, ValShape::Map(_)) => {
                "a key written out, like `HOME`, names a record field, and this is a map, whose \
             keys are data: read it with a computed key (`$m[$k]`) or with `get $m HOME default`"
            }
            (Reason::RecordFieldRead, ValShape::List(_)) => {
                "a list is read by position: `$xs[0]`, or `nth $i $xs` for a computed one"
            }
            (Reason::MapKeyRead, ValShape::Record(_)) => {
                "a computed key reads a map, and this is a record, whose fields have names: \
             write the name, as in `$r[host]`"
            }
            (Reason::MapKeyRead, ValShape::List(_)) => {
                "a computed key reads a map; for a list element at a computed position, \
             write `nth $i $xs`"
            }
            (Reason::ListPositionRead, ValShape::Record(_) | ValShape::Map(_)) => {
                "a whole number reads a list element; a field whose name is digits is written \
             quoted, as in `$r['0']`"
            }
            (Reason::MapIndexKey, ValShape::Int) => {
                "a computed key reads a map, whose keys are Strings; for a list position, \
             write `nth $i $xs`"
            }
            (Reason::MapIndexKey, ty) if !matches!(ty, ValShape::String) => {
                "a computed key reads a map, whose keys are Strings; convert it with `str`"
            }
            (Reason::RecordFieldRead | Reason::ListPositionRead | Reason::MapKeyRead, ty) => {
                match ty {
                    ValShape::Thunk(_) => {
                        "run the block first, then index its result: `!{!$t}[field]` \
             (`!$t[field]` reads `field` off `$t` and forces *that*)"
                    }
                    ValShape::Bytes => "decode bytes first: `bytes-to-string $b`",
                    ValShape::Handle(..) => "await the handle first: `await $h`",
                    ValShape::String => {
                        "text is not read with `[…]`; use `slice $s $[0] $[80]` or `lines $s`"
                    }
                    ValShape::Unit | ValShape::Bool | ValShape::Int | ValShape::Float => {
                        "only records, lists and maps are read with `[…]`"
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        .to_string(),
    )
}

/// A list where `Bytes` was wanted, or the reverse.  Every byte-channel writer
/// takes one argument type, so the hint must hold for each of them.
fn byte_writer_hint([expected, actual]: [&ValShape; 2]) -> Option<String> {
    let list_for_bytes =
        |a: &ValShape, b: &ValShape| matches!(a, ValShape::List(_)) && matches!(b, ValShape::Bytes);
    (list_for_bytes(expected, actual) || list_for_bytes(actual, expected)).then(|| {
        "Bytes are not a list: read them as text with `bytes-to-string $b`, or as \
         lines with `lines !{bytes-to-string $b}`; a list of numbers is written as \
         Bytes by `ints-to-bytes`, a list of lines by `to-lines`"
            .to_string()
    })
}

/// The longest prefix of `name` that ends just before a `-` and is bound:
/// `-` continues a name, so `$os-$arch` reads `$os-`.
pub(crate) fn hyphen_boundary(name: &str, is_bound: impl Fn(&str) -> bool) -> Option<&str> {
    name.rmatch_indices('-')
        .map(|(i, _)| &name[..i])
        .find(|p| !p.is_empty() && is_bound(p))
}

pub(crate) fn hyphen_boundary_hint(prefix: &str) -> String {
    format!("`${prefix}` is defined, and `-` continues a name: write `$({prefix})` to end it there")
}

/// Suggest the most specific likely meaning of an unbound `$name`.
fn unbound_variable_hint(name: &str, suggestions: &[String], parenthesised: bool) -> String {
    if name == "STATUS" {
        return "there is no status register: a failure raises an error record: catch it with \
                `try` and read `$e[status]` and `$e[message]` from the handler's argument"
            .into();
    }
    let environment = name
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if parenthesised && !environment {
        let near = (suggestions.first())
            .filter(|near| strsim::damerau_levenshtein(name, near) == 1)
            .map_or_else(String::new, |near| format!("; did you mean `${near}`?"));
        return format!("to run `{name}` and use its output, write `!{{{name}}}`{near}");
    }
    let names: Vec<_> = suggestions.iter().map(|s| format!("`${s}`")).collect();
    if let Some((last, init)) = names.split_last() {
        let lead = if init.is_empty() {
            String::new()
        } else {
            format!("{} or ", init.join(", "))
        };
        return format!("did you mean {lead}{last}?");
    }
    if environment {
        return format!("environment variables are read as `!{{env}}[{name}]`");
    }
    "check the spelling, or define it with `let` before this line".into()
}

fn key_list(missing: &[(&str, Option<&str>)]) -> String {
    missing
        .iter()
        .map(|(key, _)| *key)
        .collect::<Vec<_>>()
        .join(", ")
}

fn unknown_key_message(table: &Table, key: &str) -> String {
    let offered = table.offered();
    let near = match crate::text::near_names(key, offered.iter().copied(), 1)[..] {
        [near] => format!(" (did you mean '{near}'?)"),
        _ => String::new(),
    };
    format!(
        "unknown key '{key}': `{form}` takes {list}{near}",
        form = table.form,
        list = offered.join(", "),
    )
}

impl Unwritten {
    fn label(&self) -> String {
        match self {
            Self::Nothing => "no options here".into(),
            Self::Variable(name) => format!("`${name}` hides which keys it holds"),
            Self::Spread => "a spread hides which keys it brings".into(),
            Self::Computed => "a computed value hides its keys".into(),
            Self::Map => "a map".into(),
            Self::List => "a list".into(),
            Self::Block { params } => format!("a block of {}", plural(*params, "parameter")),
            Self::Let => "a `let`".into(),
            Self::Unit => "`()` is no table".into(),
            Self::Value => "not a record".into(),
        }
    }
}

fn written_record(first: Option<&str>, value: &str) -> String {
    first.map_or_else(|| "[…]".into(), |key| format!("[{key}: {value}]"))
}

fn options_not_written_hint(table: &Table, found: &Unwritten) -> String {
    let first = table.offered().first().copied();
    let record = written_record(first, "…");
    let returned = code(&format!("return {record}"));
    let unless_total = |advice| if table.total { "" } else { advice };
    match found {
        Unwritten::Nothing => {
            format!("end the file in {returned}, or `return ()` to restrict nothing on purpose")
        }
        Unwritten::Variable(name) => format!(
            "write each key here and compute only the values: {returned}; {} cannot stand for the options",
            code(&format!("${name}"))
        ),
        Unwritten::Spread | Unwritten::Computed => format!(
            "write each key here and compute only the values: {}",
            code(&format!("return {}", written_record(first, "$value, …")))
        ),
        Unwritten::Map => {
            let map = first.map_or_else(|| "[:, …]".into(), |key| format!("[:, {key}: …]"));
            format!(
                "`{}`'s keys are labels: write a record, {}, not a map, {}",
                table.form,
                code(&record),
                code(&map)
            )
        }
        Unwritten::List => format!(
            "`[]` is the empty list, not a record{}",
            unless_total("; a file with nothing to set ends in `return ()`")
        ),
        Unwritten::Let | Unwritten::Unit | Unwritten::Value => format!(
            "end the file in {returned}{}",
            unless_total(", or `return ()` to set nothing")
        ),
        Unwritten::Block { .. } => format!("end the file in {returned}, not a block"),
    }
}

/// The tags of `known` within edit distance of `tag`, as written, nearest first.
fn near_tags<'a>(tag: &str, known: &'a [String]) -> Vec<&'a str> {
    let bare = |k: &'a String| k.trim_start_matches(TAG_PREFIX);
    let near = crate::text::near_names(tag, known.iter().map(bare), 1);
    known
        .iter()
        .filter(|k| near.contains(&bare(k)))
        .map(String::as_str)
        .collect()
}

/// Whether a type is tagged, beneath the lists around it.
fn is_tagged(nodes: &Nodes, mut ty: ValIx) -> bool {
    // A list of itself is at most every node deep.
    for _ in 0..nodes.size() {
        match nodes[ty].shape {
            ValShape::List(elem) => ty = elem,
            ValShape::Variant(_) => return true,
            _ => return false,
        }
    }
    false
}

/// Explain an unknown vocabulary tag or a payload type mismatch.
fn vocab_mismatch(vocab: &Vocab, types: &Graph<[ValIx; 2]>) -> Option<String> {
    let advice = match types.root().map(|v| is_tagged(types, v)) {
        [true, true] if !untagged_mismatch(types) => return None,
        [false, false] => vocab.payload,
        _ => vocab.untagged,
    };
    Some(advice.to_string())
}

/// Whether one side is a vocabulary's tag and the other is not a tag at all, or
/// one is a list of tags and the other a tag.
fn untagged_mismatch(types: &Graph<[ValIx; 2]>) -> bool {
    let [expected, actual] = (types.root()).map(|v| {
        (
            is_tagged(types, v),
            matches!(types[v].shape, ValShape::List(_)),
        )
    });
    expected.0 != actual.0 || (expected.0 && expected.1 != actual.1)
}

/// Each tag of `known` as a code span, joined as a list.
fn coded(known: &[String]) -> String {
    known.iter().map(|k| code(k)).collect::<Vec<_>>().join(", ")
}

/// A diagnostic with a headline, caret label, and the other side's origin.
struct Blame {
    headline: String,
    label: String,
    also: Option<(Span, String)>,
}

impl TypeError {
    /// Explain what was given where a declared table, a list of them or a
    /// vocabulary's tag was expected, without printing types.
    fn misplaced(&self) -> Option<Blame> {
        let TypeErrorKind::TyMismatch { types } = &self.kind else {
            return None;
        };
        let [wanted, found] = types.root().map(|side| &types[side].shape);
        let list = matches!(wanted, ValShape::List(_));
        let found = describe(found);
        let (wanted, label) = match self.reason.as_ref()? {
            Reason::Each { table, .. } if list => {
                (format!("a list of {}s", table.form), found.into())
            }
            Reason::Each { table, .. } | Reason::Declared(table) => {
                (format!("the record `{}`", table.form), found.into())
            }
            Reason::Vocabulary(vocab) if untagged_mismatch(types) => {
                let wanted = if list {
                    format!("a list of {}s", vocab.noun())
                } else {
                    indefinite(vocab.noun())
                };
                (wanted, self.kind.render_label())
            }
            _ => return None,
        };
        Some(Blame {
            headline: format!("expected {wanted}, got {found}"),
            label,
            also: None,
        })
    }

    /// Explain the type clash using its specific reason.
    fn clash(&self) -> Option<Blame> {
        let reason = self.reason.as_ref().filter(|_| self.kind.is_type_clash())?;
        let whole = self.whole.as_ref().unwrap_or(&self.kind);
        if let Reason::Argument(argument) = reason {
            return Some(argument.blame());
        }
        let sides = sides(whole);
        if let (Reason::Block { slot, params }, TypeErrorKind::CompTyMismatch { types }) =
            (reason, whole)
        {
            if let Some(clash) = ParamsClash::beneath(types, params, types.root()) {
                return Some(clash.blame(types, slot, "this one", true));
            }
            if sides.is_none() {
                let [wanted, given] = shown(types).map(|comp| format!("{{{comp}}}"));
                return Some(slot.takes(&wanted, given, None));
            }
        }
        let ([wanted, given], made) = sides?;
        let (headline, also) = match reason {
            Reason::Block { slot, .. } => {
                let wants = match &wanted {
                    Side::Command => slot.wants("a command or a block", Some("`()`")),
                    Side::Value(is) => slot.wants("a block", Some(is)),
                };
                let values = matches!((&wanted, &given), (Side::Value(_), Side::Value(_)));
                (
                    format!("{wants}, but this one {}", given.gives()),
                    made[0].filter(|_| values).map(|at| {
                        let subject = slot.subject();
                        (at, format!("this makes {subject} return {wanted}"))
                    }),
                )
            }
            Reason::Join { form, many, .. } => (
                form.disagree(*many, [&wanted, &given]),
                (self.other).map(|part| (within(part, made[0]), wanted.to_string())),
            ),
            Reason::LetRecSelf { name } => {
                let (must, whose) = match (&wanted, &given) {
                    (Side::Command, _) => ("it must be", ""),
                    (_, Side::Command) => ("it must return", "'s result"),
                    _ => ("its result must be", "'s result"),
                };
                (
                    format!("`{name}` {}, but {must} {wanted}", given.gives()),
                    (self.other)
                        .map(|at| (at, format!("`{name}`{whose} is used as {wanted} here"))),
                )
            }
            Reason::Operand { op, name, .. } => {
                let subject = name.as_deref().map_or_else(|| "this".into(), code);
                let (op, does) = (op.map_or("-", BinaryOp::symbol), operates(*op));
                (
                    format!("{subject} is {given}, but `{op}` {does}"),
                    (name.as_ref().and(made[1]))
                        .map(|at| (at, format!("this makes {subject} {given}"))),
                )
            }
            Reason::Operands(op) => {
                let does = match op {
                    BinaryOp::Arith(_) => operates(Some(*op)),
                    _ => "compares values",
                };
                let op = op.symbol();
                (
                    format!("`{op}` {does} of one type, but its sides are {wanted} and {given}"),
                    self.other.map(|left| (left, wanted.to_string())),
                )
            }
            _ => return None,
        };
        Some(Blame {
            headline,
            label: given.to_string(),
            also,
        })
    }

    fn blame(&self) -> Blame {
        self.misplaced()
            .or_else(|| self.clash())
            .unwrap_or_else(|| self.told())
    }

    /// Explain the error kind, refined by its reason.
    fn told(&self) -> Blame {
        let mut told = Blame {
            headline: self.kind.render_message(),
            label: self.kind.render_label(),
            also: self.kind.witness(),
        };
        let Some(reason) = &self.reason else {
            return told;
        };
        match (&self.kind, reason) {
            (TypeErrorKind::BlockWaits { params }, _) => {
                let this = match reason {
                    Reason::RedirectShape(_) => "this one",
                    Reason::ReturnShape => "it",
                    _ => "this block",
                };
                let must = reason.runs().unwrap_or_default();
                told.headline = format!("{must}, but {this} takes {}", parameters(params));
            }
            (
                TypeErrorKind::RowExtraField {
                    label: Label::Case(tag),
                    ..
                },
                Reason::Vocabulary(vocab),
            ) => told.headline = vocab.refuse(tag).to_string(),
            // The unifier does not say which side was `()`, so these are true of either.
            (TypeErrorKind::ReadAsUnit { .. }, Reason::PipelineStageWrites { .. }) => {
                told.label = "piped on here".into();
            }
            (TypeErrorKind::ReadAsUnit { .. }, Reason::Join { .. }) => {
                told.label = "the arms disagree here".into();
            }
            (TypeErrorKind::CompTyMismatch { .. }, Reason::Join { .. })
                if part_takes_argument(self)
                    && let Some(must) = reason.runs() =>
            {
                told.headline = format!("{must}, but this one takes an argument");
            }
            (TypeErrorKind::ArgumentCount { .. }, Reason::Join { form, many }) => {
                if let (Some(part), Some(TypeErrorKind::CompTyMismatch { types })) =
                    (self.other, &self.whole)
                    && let Some(ready) = (types.root().into_iter())
                        .find(|&comp| matches!(types[comp].shape, CompShape::Return(..)))
                {
                    let (_, [noun, _]) = form.words();
                    let which = if *many { "another" } else { "the other" };
                    let says = format!("{which} {noun} {}", producing(types, ready));
                    told.also = Some((within(part, decided_at(types, ready)), says));
                }
            }
            _ => {}
        }
        told
    }

    pub fn message(&self) -> String {
        self.blame().headline
    }
}

impl Callee {
    pub(super) fn of(name: Option<&str>) -> Self {
        Self(name.map(Into::into))
    }
}

impl std::fmt::Display for Callee {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(name) => f.write_str(&code(name)),
            None => f.write_str("the block"),
        }
    }
}

impl ParamSlot {
    /// It takes `what`, which `returns` something, for this parameter.
    fn wants(&self, what: &str, returns: Option<&str>) -> String {
        let callee = &self.callee;
        let place = match (&self.param, self.nth) {
            (Some(param), _) => format!(" for `{param}`"),
            (None, Some(nth)) => format!(" as its {} argument", ordinal(nth)),
            (None, None) => String::new(),
        };
        match returns {
            Some(is) if place.is_empty() => format!("{callee} takes {what} that returns {is}"),
            Some(is) => format!("{callee} takes,{place}, {what} that returns {is}"),
            None => format!("{callee} takes {what}{place}"),
        }
    }

    /// It takes `wanted`, but was given `given`.
    fn takes(&self, wanted: &str, given: String, also: Option<(Span, String)>) -> Blame {
        Blame {
            headline: format!("{}, but this is {given}", self.wants(wanted, None)),
            label: given,
            also,
        }
    }

    /// The parameter as a noun.
    fn subject(&self) -> String {
        let Self { callee, param, nth } = self;
        match (param, nth) {
            (Some(param), _) => format!("`{param}`"),
            (None, Some(nth)) => format!("{callee}'s {} argument", ordinal(*nth)),
            (None, None) => format!("{callee}'s argument"),
        }
    }
}

/// How many arguments or parameters there are, after a verb.
fn count(n: usize) -> String {
    if n == 0 { "none".into() } else { n.to_string() }
}

/// How many `params` are, and which.
fn parameters(params: &[Option<Name>]) -> String {
    let names = named(params).map_or_else(String::new, |names| format!(", {names}"));
    format!("{}{names}", plural(params.len(), "parameter"))
}

/// One side of a clash: a command, or a producer of a value and what that is.
enum Side {
    Command,
    Value(String),
}

impl std::fmt::Display for Side {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Command => "a command",
            Self::Value(is) => is,
        })
    }
}

impl Side {
    fn gives(&self) -> String {
        let does = match self {
            Self::Command => "is",
            Self::Value(_) => "returns",
        };
        format!("{does} {self}")
    }
}

/// The expected and actual sides and their source spans.
fn sides(kind: &TypeErrorKind) -> Option<([Side; 2], [Option<Span>; 2])> {
    let is = if let Some((value, command_found)) = command_against_value(kind) {
        let value = Side::Value(describe(value).into());
        if command_found {
            [value, Side::Command]
        } else {
            [Side::Command, value]
        }
    } else {
        let (nodes, wanted, found) = value_sides(kind)?;
        contrasted(nodes, [wanted, found]).map(Side::Value)
    };
    let made = match kind {
        TypeErrorKind::CompTyMismatch { types } => types.root().map(|c| decided_at(types, c)),
        TypeErrorKind::TyMismatch { types } => types.root().map(|v| types[v].witness),
        _ => [None; 2],
    };
    Some((is, made))
}

/// Describe how `comp` produces its result.
fn producing(nodes: &Nodes, comp: CompIx) -> String {
    match nodes[comp].shape {
        CompShape::Return(GradeShape::Output, _) => Side::Command.gives(),
        CompShape::Return(_, ty) => Side::Value(describe(&nodes[ty].shape).into()).gives(),
        CompShape::Fun(..) | CompShape::Free { .. } => "takes an argument".into(),
    }
}

/// The source span that fixed the arrow or return type of `comp`.
fn decided_at(nodes: &Nodes, comp: CompIx) -> Option<Span> {
    match nodes[comp].shape {
        CompShape::Return(_, ty) => nodes[ty].witness,
        CompShape::Fun(..) | CompShape::Free { .. } => nodes[comp].witness,
    }
}

/// `witness` if it lies in `part` of a join, a finer place, or else `part`.
fn within(part: Span, witness: Option<Span>) -> Span {
    witness.filter(|&at| part.encloses(at)).unwrap_or(part)
}

impl Join {
    /// Two of its parts, or its only two, as what they give, the earlier first.
    fn disagree(self, many: bool, [one, other]: [&Side; 2]) -> String {
        let (whole, [part, parts]) = self.words();
        let but = match (self, one, other) {
            (Self::Try | Self::Exits, Side::Value(one), Side::Value(other)) => {
                format!("its body returns {one} and its handler {other}")
            }
            (Self::Try | Self::Exits, ..) => {
                format!("its body {} and its handler {}", one.gives(), other.gives())
            }
            (_, Side::Value(one), Side::Value(other)) => {
                let its = if many { "two of its" } else { "its" };
                format!("{its} {parts} return {one} and {other}")
            }
            (_, Side::Command, value) | (_, value, Side::Command) => {
                let rest = if many { "another" } else { "the other" };
                format!("one {part} is a command and {rest} {}", value.gives())
            }
        };
        format!("{whole} returns one type, but {but}")
    }
}

/// The names of an arrow spine's parameters, and what it ends in.
fn spine(nodes: &Nodes, mut comp: CompIx) -> (Vec<Option<Name>>, CompIx) {
    let mut names = Vec::new();
    // Every cycle passes through data, so an arrow spine ends.
    while let CompShape::Fun(_, rest) = nodes[comp].shape {
        names.push(nodes[comp].param.clone());
        comp = rest;
    }
    (names, comp)
}

/// A block with other than the number of parameters that is wanted of it.
struct ParamsClash {
    wanted: usize,
    /// The block's `own`, then those of the block that the side of fewer
    /// parameters returns.
    params: Vec<Option<Name>>,
    own: usize,
    /// The expected type after the shared prefix.
    at: CompIx,
    /// The block's result type.
    end: CompIx,
}

const BLOCK_TYPE: &str =
    "a block's type counts its own parameters, not those of the block it returns";

impl ParamsClash {
    fn of(nodes: &Nodes, sides: [ValIx; 2]) -> Option<Self> {
        let [&ValShape::Thunk(wanted), &ValShape::Thunk(found)] =
            sides.map(|side| &nodes[side].shape)
        else {
            return None;
        };
        Self::beneath(nodes, &spine(nodes, found).0, [wanted, found])
    }

    /// Of a block of the parameters `own`, whose last ones, or none, `found` is
    /// still a function of.
    fn beneath(
        nodes: &Nodes,
        own: &[Option<Name>],
        [mut wanted, mut found]: [CompIx; 2],
    ) -> Option<Self> {
        let mut shared = own.len().checked_sub(spine(nodes, found).0.len())?;
        while let (CompShape::Fun(_, a), CompShape::Fun(_, b)) =
            (nodes[wanted].shape, nodes[found].shape)
        {
            (wanted, found, shared) = (a, b, shared + 1);
        }
        let ((more, _), (_, end)) = (spine(nodes, wanted), spine(nodes, found));
        let shorter = if more.is_empty() { wanted } else { found };
        let CompShape::Return(_, ty) = nodes[shorter].shape else {
            return None;
        };
        let mut params = own.to_vec();
        if let ValShape::Thunk(block) = nodes[ty].shape {
            params.extend(spine(nodes, block).0);
        }
        let wants = shared + more.len();
        (wants != own.len()).then_some(Self {
            wanted: wants,
            params,
            own: own.len(),
            at: wanted,
            end,
        })
    }

    /// Whether the side of fewer parameters returns a block that has some.
    fn is_curried(&self) -> bool {
        self.params.len() > self.own
    }

    /// The place that made the parameter `subject` want what it does.
    fn decider(&self, nodes: &Nodes, subject: &str) -> Option<(Span, String)> {
        let does = if self.own < self.wanted {
            format!("take {}", plural(self.wanted, "argument"))
        } else if self.is_curried() {
            "return a block".into()
        } else {
            return None;
        };
        let at = decided_at(nodes, self.at)?;
        Some((at, format!("this makes {subject} {does}")))
    }

    /// `this` is the block, which may be `written` in place.
    fn blame(&self, nodes: &Nodes, slot: &ParamSlot, this: &str, written: bool) -> Blame {
        let (own, curried, too_few) = (self.own, self.is_curried(), self.own < self.wanted);
        let next = ordinal(own + 1);
        let what = format!("a block of {}", plural(self.wanted, "parameter"));
        let wants = slot.wants(&what, (curried && !too_few).then_some("a block"));
        let mut headline = format!("{wants}, but {this} has {}", count(own));
        if curried && too_few {
            write!(headline, " and returns a block for the {next}")
                .expect("writing to a string cannot fail");
        }
        let takes = match own {
            0 => "takes nothing".into(),
            _ => format!("takes {}", which(&self.params[..own], 0, "parameter")),
        };
        let label = match (too_few, written) {
            (true, true) => format!("returned in place of a {next} parameter"),
            (true, false) if curried => {
                let rest = which(&self.params, own, "parameter");
                format!("{takes}, then returns a block for {rest}")
            }
            (true, false) => format!("{takes}, then {}", producing(nodes, self.end)),
            (false, _) if curried => format!("{takes} at once"),
            (false, false) => takes,
            (false, true) => {
                let rest = which(&self.params, self.wanted, "parameter");
                format!("nothing is passed for {rest}")
            }
        };
        Blame {
            headline,
            label,
            also: self.decider(nodes, &slot.subject()),
        }
    }
}

/// The place that made the parameter `slot`, or a part of it, what the
/// argument is not; `types` are theirs, whole.  Nothing is said of a clash
/// that does not lie in one place.
pub(super) fn decider(slot: &ParamSlot, types: &Graph<[ValIx; 2]>) -> Option<(Span, String)> {
    let nodes: &Nodes = types;
    let ([mut wanted, mut found], mut subject, mut many) = (types.root(), slot.subject(), false);
    // Bounded: a type may be cyclic.
    for _ in 0..nodes.size() {
        match (&nodes[wanted].shape, &nodes[found].shape) {
            (ValShape::List(a), ValShape::List(b)) => {
                (wanted, found, many) = (*a, *b, true);
                subject = format!("the elements of {subject}");
            }
            (ValShape::Record(a), ValShape::Record(b)) => {
                let (label, a, b) = a.unique_labels().into_iter().find_map(|(label, a)| {
                    let (_, b) = b.labels.iter().find(|(other, _)| other == label)?;
                    differ(nodes, a.item, b.item).then_some((label, a.item, b.item))
                })?;
                (wanted, found, many) = (a, b, false);
                subject = format!("the field `{label}` of {subject}");
            }
            (ValShape::Thunk(_), ValShape::Thunk(_)) => {
                return ParamsClash::of(nodes, [wanted, found])?.decider(nodes, &subject);
            }
            (want, _) => {
                let at = (nodes[wanted].witness).filter(|_| differ(nodes, wanted, found))?;
                let each = if many { "each " } else { "" };
                return Some((at, format!("this makes {subject} {each}{}", describe(want))));
            }
        }
    }
    None
}

/// Whether two types differ, going by their heads or by what is beneath two
/// that agree in theirs.
fn differ(nodes: &Nodes, a: ValIx, b: ValIx) -> bool {
    match (&nodes[a].shape, &nodes[b].shape) {
        (ValShape::Free { .. }, ValShape::Free { .. }) => false,
        (ValShape::Free { kind, .. }, shape) | (shape, ValShape::Free { kind, .. }) => {
            shape.head().is_some_and(|head| !kind.admits(head))
        }
        _ => !nodes.bisimilar(Ix::Val(a), Ix::Val(b)),
    }
}

impl Argument {
    fn blame(&self) -> Blame {
        let Self {
            slot, name, types, ..
        } = self;
        if let Some(clash) = ParamsClash::of(types, types.root()) {
            let this = name
                .as_ref()
                .map_or_else(|| "this one".into(), |name| code(name));
            return clash.blame(types, slot, &this, false);
        }
        let also = decider(slot, types);
        let [takes, given] = contrasted(types, types.root());
        slot.takes(&takes, given, also)
    }
}

/// Describe the operation. `None` represents unary `-`.
const fn operates(op: Option<BinaryOp>) -> &'static str {
    match op {
        None => "negates numbers",
        Some(BinaryOp::Arith(ArithOp::Add)) => "adds numbers",
        Some(BinaryOp::Arith(ArithOp::Sub)) => "subtracts numbers",
        Some(BinaryOp::Arith(ArithOp::Mul)) => "multiplies numbers",
        Some(BinaryOp::Arith(ArithOp::Div)) => "divides numbers",
        Some(BinaryOp::Arith(ArithOp::Mod)) => "gives the remainder of Ints",
        Some(BinaryOp::Compare(_)) => "compares numbers",
        Some(BinaryOp::Eq(_)) => "compares data",
    }
}

/// Help for an argument that is not a matter of its shape alone.
fn sent_hint(argument: &Argument) -> Option<String> {
    let Argument { slot, types, .. } = argument;
    if let (true, Callee(Some(name)), Some(param)) = (argument.recursive, &slot.callee, &slot.param)
    {
        return Some(format!(
            "inside its own definition, `{name}` is not generic: every call it makes to itself \
             must give `{param}` the same type"
        ));
    }
    (ParamsClash::of(types, types.root()).is_some_and(|clash| clash.is_curried()))
        .then(|| BLOCK_TYPE.into())
}

impl Reason {
    /// Explain why a computation must run without further arguments.
    pub(super) fn runs(&self) -> Option<String> {
        Some(match self {
            Self::DiscardedValueShape => "a statement must run".into(),
            Self::ElselessBody => "the body of an `if` without `else` must run".into(),
            Self::ReturnShape => "this block must run".into(),
            Self::PipelineStageShape => "a pipeline stage must run".into(),
            Self::RedirectShape(op) => format!("a block redirected with `{op}` must run"),
            Self::Join { form, .. } => form.producer_texts()?[0].into(),
            _ => return None,
        })
    }
}

/// Why a call short of arguments is wrong where it stands.
fn short_hint(reason: &Reason) -> String {
    const NOTHING: &str = "short of an argument, a call runs nothing";
    let must = match reason {
        Reason::PipelineStageShape => return STAGE_INPUT.into(),
        Reason::RedirectShape(op @ ("<" | "<<")) => {
            return format!("{NOTHING}, so it reads nothing from `{op}`");
        }
        Reason::RedirectShape(op) => {
            return format!("{NOTHING}, so it writes nothing for `{op}` to send");
        }
        Reason::Block { slot, .. } => Some(format!("{}'s block must return a value", slot.callee)),
        _ => reason.runs(),
    };
    let must = must.map_or_else(String::new, |must| format!(", and {must}"));
    format!("{NOTHING}: it is a function of the rest{must}")
}

const STAGE_INPUT: &str = "a pipe feeds a stage's standard input, not its arguments";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::{CompTy, Grade, Row};
    use crate::typecheck::table::KeyRule;

    /// A decoder's call is labelled when it stands in the reported source,
    /// apart from what the report already points at.
    #[test]
    fn boundary_labels_require_a_distinct_call_in_the_primary_source() {
        use crate::source::FileId;
        let primary = Span::new(FileId(1), 10, 20);
        let call = Span::new(FileId(1), 1, 5);
        let foreign = Span::new(FileId(2), 1, 5);
        for (pos, span, labelled) in [
            (Some(primary), Some(call), true),
            (Some(primary), Some(primary), false),
            (Some(primary), Some(foreign), false),
            (Some(primary), None, false),
            (None, Some(call), false),
        ] {
            let source = WeakSource::Boundary {
                name: "from-json".into(),
                span,
            };
            let export = TypeErrorKind::UndecidedExport {
                name: "config".into(),
                scheme: crate::ty::Binders::close(|_| Ty::int()),
                source: source.clone(),
            };
            for (kind, weak) in [
                (export, None),
                (mismatch(&Ty::int(), &Ty::string()), Some(source)),
            ] {
                let error = TypeError {
                    weak,
                    ..TypeError::at(pos, kind)
                };
                let also = error.report().also;
                assert_eq!(also.is_some(), labelled, "{pos:?} {span:?}");
                if let Some(label) = also {
                    assert_eq!(label.span, Some(call));
                    assert!(label.text.contains("from-json"));
                }
            }
        }
    }

    const fn custom(keys: &'static [Key], total: bool) -> Table {
        Table {
            form: "custom",
            keys,
            total,
        }
    }
    const CHOICE_KEY: &[Key] = &[Key {
        label: "choice",
        holds: KeyRule::At(|_| Ty::string()),
        blank: None,
    }];
    static CHOICE: Table = custom(CHOICE_KEY, false);
    static TOTAL_CHOICE: Table = custom(CHOICE_KEY, true);
    static KEYLESS: Table = custom(&[], false);

    fn options(found: Unwritten, table: &'static Table) -> TypeErrorKind {
        TypeErrorKind::OptionsNotWritten { table, found }
    }

    #[test]
    fn unwritten_options_name_the_written_shape() {
        for (table, message) in [
            (
                &CHOICE,
                "this file is read as `custom`'s options, so it must end in them, `return [choice: …]`",
            ),
            (
                &KEYLESS,
                "this file is read as `custom`'s options, so it must end in them, `return […]`",
            ),
        ] {
            assert_eq!(options(Unwritten::Let, table).render_message(), message);
        }
        for (first, message, hint) in [
            (
                Some("choice"),
                "`outer` is a table: its keys are written where it is, as in `outer: [choice: …]`",
                "write here the keys that the value holds and compute only their values, as `outer: [choice: $v]` does",
            ),
            (
                None,
                "`outer` is a table: its keys are written where it is, as in `outer: […]`",
                "write here the keys that the value holds and compute only their values, as `outer: […]` does",
            ),
        ] {
            let nested = TypeErrorKind::TableNotWritten {
                key: "outer",
                first,
                found: Unwritten::Unit,
            };
            assert_eq!(nested.render_message(), message);
            assert_eq!(guidance(&nested, None).as_deref(), Some(hint));
        }
        for (found, label) in [
            (
                Unwritten::Variable("cfg".into()),
                "`$cfg` hides which keys it holds",
            ),
            (Unwritten::Block { params: 1 }, "a block of 1 parameter"),
            (Unwritten::Block { params: 2 }, "a block of 2 parameters"),
        ] {
            assert_eq!(options(found, &KEYLESS).render_label(), label);
        }
    }

    #[test]
    fn unwritten_options_hints_follow_the_shape_and_the_unit() {
        for (found, table, expected) in [
            (
                Unwritten::Variable("cfg".into()),
                &CHOICE,
                "write each key here and compute only the values: `return [choice: …]`; `$cfg` cannot stand for the options",
            ),
            (
                Unwritten::Computed,
                &CHOICE,
                "write each key here and compute only the values: `return [choice: $value, …]`",
            ),
            (
                Unwritten::Spread,
                &KEYLESS,
                "write each key here and compute only the values: `return […]`",
            ),
            (
                Unwritten::Map,
                &CHOICE,
                "`custom`'s keys are labels: write a record, `[choice: …]`, not a map, `[:, choice: …]`",
            ),
            (
                Unwritten::Map,
                &KEYLESS,
                "`custom`'s keys are labels: write a record, `[…]`, not a map, `[:, …]`",
            ),
            (
                Unwritten::List,
                &CHOICE,
                "`[]` is the empty list, not a record; a file with nothing to set ends in `return ()`",
            ),
            (
                Unwritten::Let,
                &CHOICE,
                "end the file in `return [choice: …]`, or `return ()` to set nothing",
            ),
            // A total table's trailing `let`: `()` cannot stand for it.
            (
                Unwritten::Let,
                &TOTAL_CHOICE,
                "end the file in `return [choice: …]`",
            ),
            (
                Unwritten::Value,
                &KEYLESS,
                "end the file in `return […]`, or `return ()` to set nothing",
            ),
            (
                Unwritten::Block { params: 1 },
                &CHOICE,
                "end the file in `return [choice: …]`, not a block",
            ),
        ] {
            assert_eq!(
                guidance(&options(found, table), None).as_deref(),
                Some(expected)
            );
        }
    }

    /// A total table, shaped as the manifest is.
    static TOTAL: Table = Table {
        form: "sample",
        keys: &[
            Key {
                label: "name",
                holds: KeyRule::At(|_| Ty::string()),
                blank: None,
            },
            Key {
                label: "handlers",
                holds: KeyRule::Handlers,
                blank: Some("[:]"),
            },
            Key {
                label: "tables",
                holds: KeyRule::At(|_| Ty::list(Ty::unit())),
                blank: Some("[]"),
            },
            Key {
                label: "others",
                holds: KeyRule::At(|_| Ty::list(Ty::unit())),
                blank: Some("[]"),
            },
        ],
        total: true,
    };

    /// A label-set clash at `label`, in both of the unifier's orientations.
    fn label_clashes(label: &str) -> [TypeErrorKind; 2] {
        [
            TypeErrorKind::RowExtraField {
                label: Label::Field(label.into()),
                known: vec!["name".into()],
            },
            TypeErrorKind::RowMissingField {
                label: Label::Field(label.into()),
            },
        ]
    }

    #[test]
    fn a_declared_tables_clash_is_worded_by_the_table() {
        let reason = Reason::Declared(&TOTAL);
        let declared = Some(&reason);
        for (label, expected) in [
            (
                "others",
                "`sample` needs `others`: write it at its default, `others: []`",
            ),
            ("name", "`sample` needs `name`"),
            (
                "capabilities",
                "`sample` has no key `capabilities`; it takes name, handlers, tables, others",
            ),
            (
                "table",
                "`sample` has no key `table`; did you mean `tables`?",
            ),
            (
                "colour",
                "`sample` has no key `colour`; it takes name, handlers, tables, others",
            ),
        ] {
            for kind in label_clashes(label) {
                assert_eq!(
                    guidance(&kind, declared).as_deref(),
                    Some(expected),
                    "{kind:?}"
                );
            }
        }
        let record = Ty::record(Row::empty()).extend("name", Ty::string());
        for (expected, actual) in [(&record, &Ty::int()), (&Ty::int(), &record)] {
            assert_eq!(
                guidance(&mismatch(expected, actual), declared).as_deref(),
                Some(
                    "`sample` is a record, \
                     `[name: …, handlers: [:], tables: [], others: []]`"
                )
            );
        }
    }

    #[test]
    fn missing_options_offer_defaults_only_when_all_are_declared() {
        for (missing, expected) in [
            (
                vec![("first", Some("false")), ("second", Some("`inherit"))],
                Some("write them at their defaults, `` first: false, second: `inherit ``"),
            ),
            (vec![("first", Some("false")), ("second", None)], None),
        ] {
            let kind = TypeErrorKind::OptionsMissing {
                form: "custom",
                missing,
            };
            assert_eq!(
                kind.render_message(),
                "`custom` is missing required keys: first, second"
            );
            assert_eq!(kind.render_label(), "missing: first, second");
            assert_eq!(guidance(&kind, None).as_deref(), expected);
        }
    }

    #[test]
    fn unknown_options_keep_the_tables_suggestions() {
        let kind = TypeErrorKind::UnknownKey {
            table: &CHOICE,
            key: "choise".into(),
        };
        assert_eq!(
            kind.render_message(),
            "unknown key 'choise': `custom` takes choice (did you mean 'choice'?)"
        );
    }

    fn mismatch(expected: &Ty, actual: &Ty) -> TypeErrorKind {
        TypeErrorKind::of_tys(expected, actual)
    }

    fn producer_mismatch(expected: Ty, actual: Ty, grades: (Grade, Grade)) -> TypeErrorKind {
        TypeErrorKind::of_comps(
            &CompTy::ret(grades.0, expected),
            &CompTy::ret(grades.1, actual),
        )
    }

    #[test]
    fn type_too_deep_guidance_takes_priority_over_shape_reasons() {
        let head = Reason::Head {
            name: Some("d10".into()),
            operator: false,
        };
        for reason in [head, argument(), Reason::LetRecSelf { name: "f".into() }] {
            let hint = guidance(&TypeErrorKind::TypeTooDeep, Some(&reason)).unwrap();
            assert!(hint.contains("reduce the type's nesting"), "{hint}");
        }
    }

    /// An argument to `f`, of a type that says nothing.
    fn argument() -> Reason {
        let TypeErrorKind::TyMismatch { types } = mismatch(&Ty::unit(), &Ty::unit()) else {
            unreachable!("two types make a mismatch")
        };
        let slot = ParamSlot {
            callee: Callee(Some("f".into())),
            param: None,
            nth: None,
        };
        Reason::Argument(Box::new(Argument {
            slot,
            name: None,
            types,
            recursive: false,
        }))
    }

    fn join(form: Join) -> Reason {
        Reason::Join { form, many: false }
    }

    fn joins_and_arguments() -> [Reason; 4] {
        [
            argument(),
            join(Join::If),
            join(Join::Case),
            join(Join::Chain),
        ]
    }

    /// Among the outcomes of `?` and `try`, a block's own hint comes first.
    fn unrun(kind: &TypeErrorKind, reason: &Reason) -> Option<String> {
        matches!(
            reason,
            Reason::Join {
                form: Join::Chain,
                ..
            }
        )
        .then(|| unforced_hint(kind))
        .flatten()
    }

    #[test]
    fn same_grade_producer_mismatches_keep_value_shape_hints() {
        let shapes = [
            (
                Ty::record(Row::empty()),
                Ty::map(Ty::string()),
                "a record and a map",
            ),
            (Ty::variant(Row::empty()), Ty::int(), "a tagged value"),
            (
                ErrorRecord::ty(),
                Ty::string(),
                "the record `try` hands its handler",
            ),
            (Ty::bytes(), Ty::list(Ty::int()), "Bytes are not a list"),
        ];
        for (left, right, fragment) in shapes {
            for (expected, actual) in [(&left, &right), (&right, &left)] {
                let plain = mismatch(expected, actual);
                let wanted = guidance(&plain, Some(&argument()));
                let hint = wanted.as_deref().unwrap_or_default();
                assert!(hint.contains(fragment), "{hint}");
                assert!(!hint.contains("`fail`"), "{hint}");
                for grade in [Grade::Value, Grade::Var(crate::ty::GradeVar(0))] {
                    let producer =
                        producer_mismatch(expected.clone(), actual.clone(), (grade, grade));
                    for reason in joins_and_arguments() {
                        let wanted = unrun(&producer, &reason).or_else(|| wanted.clone());
                        assert_eq!(
                            guidance(&producer, Some(&reason)),
                            wanted,
                            "{producer:?}: {reason:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn command_value_grade_hints_take_priority_over_payload_shapes() {
        for value in [ErrorRecord::ty(), Ty::variant(Row::empty()), Ty::bytes()] {
            for (expected, actual, grades) in [
                (value.clone(), Ty::unit(), (Grade::Value, Grade::Output)),
                (Ty::unit(), value, (Grade::Output, Grade::Value)),
            ] {
                let producer = producer_mismatch(expected, actual, grades);
                for reason in joins_and_arguments() {
                    let wanted =
                        unrun(&producer, &reason).or_else(|| grade_hint(&producer, Some(&reason)));
                    assert!(wanted.is_some());
                    assert_eq!(guidance(&producer, Some(&reason)), wanted);
                }
            }
        }
    }

    #[test]
    fn same_grade_producer_arguments_keep_value_argument_hints() {
        for (left, right, fragment) in [
            (Ty::list(Ty::int()), Ty::string(), "`lines $s`"),
            (
                Ty::record(Row::empty()).extend("name", Ty::string()),
                Ty::string(),
                "`$x[name]`",
            ),
        ] {
            for (expected, actual) in [(&left, &right), (&right, &left)] {
                let wanted = guidance(&mismatch(expected, actual), Some(&argument()));
                assert!(wanted.as_deref().is_some_and(|h| h.contains(fragment)));
                for grade in [Grade::Value, Grade::Var(crate::ty::GradeVar(0))] {
                    let producer =
                        producer_mismatch(expected.clone(), actual.clone(), (grade, grade));
                    assert_eq!(guidance(&producer, Some(&argument())), wanted);
                }
            }
        }
    }

    /// A handler's clash is worded by its slot and by what clashed there.
    #[test]
    fn a_handlers_hint_names_its_slot_and_what_it_returned() {
        let handlers = Ty::map(Ty::thunk(CompTy::arrows([Ty::argv()], CompTy::command())));
        let deploy = || ArmTarget::Command("deploy".into());
        let params = mismatch(&Ty::argv(), &Ty::int());
        let value = producer_mismatch(Ty::unit(), Ty::int(), (Grade::Output, Grade::Value));
        let record = Ty::record(Row::empty()).extend("deploy", Ty::int());
        let map = Reason::Collection(Collection::Handlers);
        for (kind, reason, says) in [
            (
                &params,
                Reason::HandlerParams(deploy()),
                "its one parameter is the argv: a list of strings. Write it `{ |args| … }`",
            ),
            (
                &params,
                Reason::HandlerParams(ArmTarget::EveryCommand),
                "its two parameters are the name and the argv: write `{ |name args| … }`",
            ),
            (
                &value,
                Reason::StandsIn(deploy()),
                "an arm for `deploy` stands in for a command, so its value is its output; \
                 this one returns an Int: write it, `echo …`",
            ),
            (
                &value,
                Reason::StandsIn(ArmTarget::EveryCommand),
                "write it, `echo …`, or handle specific names with \
                 `handlers: [:, deploy: { |args| … }]`",
            ),
            (
                &mismatch(&handlers, &record),
                map.clone(),
                "`[deploy: …]` is a record: write `[:, deploy: { |args| … }]`",
            ),
            (
                &mismatch(&handlers, &Ty::list(Ty::int())),
                map.clone(),
                "the empty one is `[:]`, and one handler is `[:, ll: { |args| … }]`",
            ),
            (
                &value,
                map.clone(),
                "a handler stands in for a command, so its value is its output; this one \
                 returns an Int",
            ),
            // Any other clash in a map is a named handler's.
            (&params, map, "its one parameter is the argv"),
        ] {
            let hint = guidance(kind, Some(&reason)).expect("a handler's hint");
            assert!(hint.contains(says), "{reason:?}: {hint}");
        }
    }

    #[test]
    fn record_for_text_hint_is_the_same_in_both_orders() {
        let entry = || {
            Ty::record(Row::empty())
                .extend("size", Ty::int())
                .extend("name", Ty::string())
        };
        let forward = argument_hint(&mismatch(&entry(), &Ty::string()));
        let backward = argument_hint(&mismatch(&Ty::string(), &entry()));
        assert!(
            forward
                .as_deref()
                .is_some_and(|h| h.contains("(available: name, size)") && h.contains("`$x[name]`"))
        );
        assert_eq!(forward, backward);
        let point = Ty::record(Row::empty()).extend("x", Ty::int());
        assert_eq!(argument_hint(&mismatch(&point, &Ty::string())), None);
    }
}
