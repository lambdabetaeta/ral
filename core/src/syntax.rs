//! Surface syntax: the AST, the lexer, the parser, and the helpers that work
//! on raw source text.

pub mod ast;
pub mod highlight;
pub mod lexer;
pub(crate) mod numeral;
mod op;
pub mod parser;
mod pattern;
pub(crate) mod quote;
mod redirect;
mod report;

pub use op::{ArithOp, BinaryOp, CompareOp, EqOp};
pub use pattern::{FieldPattern, Pattern};
pub use quote::{is_bare_word, quote_word};
pub use redirect::{Redirect, Redirects, StderrTarget, StdinSource, WriteMode};

use std::sync::Arc;

/// An identifier the syntax and IR bind or mention: a variable, a pattern name,
/// a bare command head, a variant label. Shared, not copied — a bind, a capture
/// and a label clone a pointer.
pub type Name = Arc<str>;

/// The control operators: the stage heads `parse_control_op` reads.
pub(crate) const CONTROL_OPERATORS: [&str; 8] = [
    "try", "guard", "within", "grant", "audit", "spawn", "gather", "use",
];

/// The reserved flow and binding words, beside [`CONTROL_OPERATORS`].
pub(crate) const FLOW_KEYWORDS: [&str; 6] = ["if", "elsif", "else", "let", "return", "case"];

/// True when `word` is a control operator.
pub fn is_control_operator(word: &str) -> bool {
    CONTROL_OPERATORS.contains(&word)
}

/// True when `word` is a ral keyword: control flow, or a control operator.
///
/// Sole source of the vocabulary — the parser's `is_reserved` and exarch's
/// syntax highlighter both consult it, so the two cannot drift.  Value
/// literals (`true`, `false`) are not keywords; they classify through
/// [`ast::WordLiteral`].
pub fn is_keyword(word: &str) -> bool {
    is_control_operator(word) || FLOW_KEYWORDS.contains(&word)
}

/// Recursion cap for the front end, enforced independently by the lexer over
/// its delimiter stack and the parser over descent depth: it turns a would-be
/// host-stack overflow on input like `{{{{…}}}}` into a clean rejection.
pub(crate) const NESTING_DEPTH_LIMIT: usize = 64;

/// One wording for both enforcement sites, naming the same limit.
pub(crate) fn nesting_too_deep_message() -> String {
    format!(
        "nesting is too deep (more than {NESTING_DEPTH_LIMIT} levels of \
         brackets, braces, or expression blocks): simplify the input"
    )
}

/// One wording for both sites that meet the bash-heredoc reflex: the lexer,
/// when the payload is glued to `<<`, and the parser, when it is a bare word.
pub(crate) const NO_HEREDOCS: &str = "ral has no heredocs: `<<` feeds a string to stdin. \
     Use a raw string: `cmd << #\' ... \'#`, which may use newlines";

/// Shared refusal: the parser rejects `Token::Expr` before `parse_atom`
/// erases `$[...]` provenance; the elaborator validates all other operands.
pub(crate) const USE_WRITTEN_PATH: &str = "`use` takes a written path: the module is read \
     when this script is checked, before it runs. Write the path out: relative to this file, \
     or headed by `~` or `xdg:`.";

/// One wording for both binding positions that refuse a keyword: a plain
/// binder and a `...rest` name.
pub(crate) fn reserved_keyword_message(name: &str) -> String {
    format!("'{name}' is a reserved keyword and cannot be used as a binding name")
}
