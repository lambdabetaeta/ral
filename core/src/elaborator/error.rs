//! The elaborator's refusals, each under its own `E` code.

use crate::diagnostic::{Label, Report};
use crate::source::{Span, Spanned};
use crate::syntax::{self, Name, ast::Ast, numeral};

pub type ElaborateError = Spanned<ElaborateErrorKind>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElaborateErrorKind {
    /// A `use` operand that is not a written path.
    UseNotWritten,
    /// `$SCRIPT` in a source with no file behind it.
    ScriptUnavailable,
    /// `SCRIPT` as a binder.
    ScriptBound,
    /// A block names one defined past its stretch.
    BlockPastStatement { name: Name },
    /// An arm of `if` or `case` that would run before the form chose;
    /// `forced` when it is written `!{…}`.
    ArmWouldRun { forced: bool },
    /// `...` in the arguments of a value.
    SpreadIntoApplication,
    /// A record literal's field written again, `first` at its first writing.
    DuplicateField { label: Name, first: Option<Span> },
    /// A map literal's key written again.
    DuplicateKey { key: Name, first: Option<Span> },
    /// A redirect or a `|` on a value.
    IdleValue(Idle),
    /// A numeral its kind cannot hold, where its number is wanted.
    NumeralTooLarge {
        numeral: Name,
        shape: numeral::Shape,
    },
}

/// What an [`ElaborateErrorKind::IdleValue`] was written as, which decides the
/// way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idle {
    /// A block or a lambda, written out.
    Block,
    /// `$x` or `$x[k]`.
    Held,
    /// Made by forcing, under a `<` or `2>` that covers none of the forces.
    Forced,
    /// `()` or `''` sent to a file.
    Empty,
    /// Fed by a `|`.
    Piped,
    Data,
}

impl Idle {
    /// How `written`, a value, was meant: `piped` if a `|` feeds it, `to_file`
    /// if `>` takes its output.
    pub(super) fn of(written: &Ast<'_>, piped: bool, to_file: bool) -> Self {
        match written {
            Ast::Return(Some(value)) => Self::of(&value.item, piped, to_file),
            Ast::Block(_) | Ast::Lambda { .. } => Self::Block,
            Ast::Variable(_) | Ast::Index { .. } => Self::Held,
            Ast::Unit | Ast::Return(None) if to_file => Self::Empty,
            Ast::Literal(text) if to_file && text.is_empty() => Self::Empty,
            _ if piped => Self::Piped,
            _ => Self::Data,
        }
    }
}

impl ElaborateErrorKind {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UseNotWritten => "E0001",
            Self::ScriptUnavailable => "E0002",
            Self::ScriptBound => "E0003",
            Self::BlockPastStatement { .. } => "E0004",
            Self::ArmWouldRun { .. } => "E0005",
            Self::SpreadIntoApplication => "E0006",
            Self::DuplicateField { .. } => "E0007",
            Self::DuplicateKey { .. } => "E0008",
            Self::IdleValue(_) => "E0009",
            Self::NumeralTooLarge { .. } => "E0010",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::UseNotWritten => syntax::USE_WRITTEN_PATH.into(),
            Self::ScriptUnavailable => {
                "$SCRIPT: no script name here (the REPL, `-c`, and preloaded sources have none)"
                    .into()
            }
            Self::ScriptBound => {
                "$SCRIPT names the file being compiled, not a name you can bind".into()
            }
            Self::BlockPastStatement { name } => format!(
                "a block further down defines `{name}`, but a statement between them hides it \
                 from this block"
            ),
            Self::ArmWouldRun { .. } => "an arm is a block, or a name holding one".into(),
            Self::SpreadIntoApplication => syntax::spread_refusal("this head takes its arguments"),
            Self::DuplicateField { label, .. } => {
                format!("this record literal writes the field '{label}' twice")
            }
            Self::DuplicateKey { key, .. } => {
                format!("this map literal writes the key '{key}' twice")
            }
            Self::IdleValue(Idle::Block) => "this block is not run: written out it is a value, \
                 and a redirect or a `|` does not run it"
                .into(),
            Self::IdleValue(Idle::Forced) => "a value reads and writes nothing, so this redirect \
                 covers nothing: what is forced to make the value runs before it"
                .into(),
            Self::IdleValue(_) => {
                "a value reads and writes nothing, so a redirect or a `|` cannot act on it".into()
            }
            Self::NumeralTooLarge { numeral, shape } => shape.too_large(numeral),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::UseNotWritten => "not a written path".into(),
            Self::ScriptUnavailable => "no script here".into(),
            Self::ScriptBound => "binds SCRIPT".into(),
            Self::BlockPastStatement { name } => format!("refers to `{name}`"),
            Self::ArmWouldRun { .. } => "computed here".into(),
            Self::SpreadIntoApplication => "spread here".into(),
            Self::DuplicateField { label: key, .. } | Self::DuplicateKey { key, .. } => {
                format!("'{key}' again")
            }
            Self::IdleValue(Idle::Block) => "not run".into(),
            Self::IdleValue(_) => "a value".into(),
            Self::NumeralTooLarge { .. } => "too large".into(),
        }
    }

    pub fn hint(&self) -> Option<String> {
        let hint = match self {
            Self::UseNotWritten | Self::ScriptUnavailable => return None,
            Self::ScriptBound => "choose another name".into(),
            Self::BlockPastStatement { .. } => "move that definition up, so that only block \
                 definitions of different names stand between them, or rename it"
                .into(),
            Self::ArmWouldRun { forced: true } => "remove the `!`: `{ … }` is the block itself, \
                 and `!{ … }` would run it before the arm is chosen"
                .into(),
            Self::ArmWouldRun { forced: false } => {
                "to compute the block first, bind it: `let arm = $arms[a]`".into()
            }
            Self::SpreadIntoApplication => syntax::SPREAD_INTO_VALUE_HINT.into(),
            Self::DuplicateField { label, .. } => format!(
                "a record has one value per field, so keep whichever '{label}' you meant; \
                 to update a field a spread supplies, write it once after the spread, \
                 as in `[...$m, {label}: …]`"
            ),
            Self::DuplicateKey { key, .. } => {
                format!("a map holds one value per key: keep whichever '{key}' you meant")
            }
            Self::IdleValue(idle) => match idle {
                Idle::Block => {
                    "`!{ … }` runs a block; a lambda runs once given its argument, as in \
                     `{ |x| … } $v`"
                }
                Idle::Held => {
                    "if it holds a block, `!$x` or `!$x[k]` runs it, and so does a bound name \
                     alone, as in `x > log`; if it is data, `echo $x` or an encoder writes it"
                }
                Idle::Forced => {
                    "put the redirect inside the force, as in `!{from-line < in}`, or force the \
                     whole: `!{ return !{from-line} } < in`"
                }
                Idle::Empty => "`to-string '' > f` empties or creates a file",
                Idle::Piped => {
                    "to drop what is piped in and return a value, write \
                     `cmd > /dev/null; return 5`"
                }
                Idle::Data => "`echo`, or an encoder such as `to-json`, writes it",
            }
            .into(),
            Self::NumeralTooLarge { numeral, .. } => numeral::quote_hint(numeral),
        };
        Some(hint)
    }
}

impl ElaborateError {
    pub fn report(&self) -> Report {
        let first = match self.item {
            ElaborateErrorKind::DuplicateField { first, .. }
            | ElaborateErrorKind::DuplicateKey { first, .. } => first,
            _ => None,
        };
        Report {
            code: Some(self.item.code()),
            message: self.item.message(),
            at: Some(Label {
                span: self.span,
                text: self.item.label(),
            }),
            also: first.map(|span| Label {
                span: Some(span),
                text: "first written here".into(),
            }),
            hint: self.item.hint(),
        }
    }
}
