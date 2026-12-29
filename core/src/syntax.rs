//! Surface syntax: the AST, the lexer, the parser, and the helpers that work
//! on raw source text.

pub mod ast;
mod elem;
pub mod highlight;
pub mod lexer;
pub(crate) mod numeral;
mod op;
pub mod parser;
mod pattern;
pub(crate) mod quote;
mod redirect;
mod report;

pub use elem::{Elem, Keyed};
pub use op::{ArithOp, BinaryOp, CompareOp, EqOp};
pub use pattern::{FieldPattern, Pattern};
pub use quote::{
    heads_command, in_sentence, is_abbrev_word, is_hidden, printable, quote_word, quoted,
    quoted_any,
};
pub use redirect::{Redirect, Redirects, StderrTarget, StdinSource, WriteMode};

use std::sync::Arc;

/// A shared identifier: a variable, binder, bare command head, or variant label.
pub type Name = Arc<str>;

/// The control operators: the stage heads `parse_control_op` reads.
pub(crate) const CONTROL_OPERATORS: [&str; 9] = [
    "try", "exits", "guard", "within", "grant", "audit", "spawn", "gather", "use",
];

/// The reserved flow and binding words, beside [`CONTROL_OPERATORS`].
pub(crate) const FLOW_KEYWORDS: [&str; 6] = ["if", "elsif", "else", "let", "return", "case"];

/// True when `word` is a control operator.
pub fn is_control_operator(word: &str) -> bool {
    CONTROL_OPERATORS.contains(&word)
}

/// True when `word` is a ral keyword: control flow, or a control operator.
pub fn is_keyword(word: &str) -> bool {
    is_control_operator(word) || FLOW_KEYWORDS.contains(&word)
}

/// Recursion cap for the front end, enforced independently by the lexer over
/// its delimiter stack and the parser over descent depth: it turns a would-be
/// host-stack overflow on input like `{{{{…}}}}` into a clean rejection.
pub(crate) const NESTING_DEPTH_LIMIT: usize = 64;

/// The nesting-limit diagnostic for the lexer and parser.
pub(crate) fn nesting_too_deep_message() -> String {
    format!(
        "nesting is too deep (more than {NESTING_DEPTH_LIMIT} levels of \
         brackets, braces, or expression blocks): simplify the input"
    )
}

/// The diagnostic for heredoc-style payloads glued to `<<` or written bare.
pub(crate) const NO_HEREDOCS: &str = "ral has no heredocs: `<<` feeds a string to stdin. \
     Use a raw string: `cmd << #\' ... \'#`, which may use newlines";

/// The help where a number met text, whichever was wanted.
pub const BARE_WORD_IS_TEXT: &str = "a bare word is text: write a number as `$[5]`, read one from \
     text with `int` or `float`, and make text of one with `str`";

/// Shared refusal: the parser rejects `Token::Expr` before `parse_atom`
/// erases `$[...]` provenance; the elaborator validates all other operands.
pub(crate) const USE_WRITTEN_PATH: &str = "`use` takes a written path: the module is read \
     when this script is checked, before it runs. Write the path out: absolute, \
     relative to this file, or bare and headed by `~` or `xdg:`.";

/// Refusal of `...` where a head takes its arguments by application; `takes`
/// says which head.
pub(crate) fn spread_refusal(takes: &str) -> String {
    format!(
        "{takes} by application, and `...` spreads an argv: which only a command, an external, \
         or a handler has"
    )
}

/// The rewrite for `...` in the application of a value.
pub(crate) const SPREAD_INTO_VALUE_HINT: &str =
    "index the list at the call, as in `$f $xs[0]`, or spread into a command";

/// The reserved-name diagnostic for plain and `...rest` binders.
pub(crate) fn reserved_keyword_message(name: &str) -> String {
    format!("'{name}' is a reserved keyword and cannot be used as a binding name")
}

/// Runs `walk`, which recurses along a term's height, on a stack grown as it
/// needs: a block, a sum, a `?` chain or a string is as high as it is long.
pub(crate) fn on_term_stack<T>(walk: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(RED_ZONE, 2 * 1024 * 1024, walk)
}

/// Whether a walk may go on where it is.
pub(crate) fn has_stack() -> bool {
    stacker::remaining_stack().is_none_or(|left| left > RED_ZONE)
}

const RED_ZONE: usize = 128 * 1024;
