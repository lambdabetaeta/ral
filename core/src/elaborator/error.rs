//! The elaborator's refusals, each under its own `E` code.

use crate::diagnostic::{Label, Report};
use crate::source::{Span, Spanned};
use crate::syntax::{self, Name};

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
