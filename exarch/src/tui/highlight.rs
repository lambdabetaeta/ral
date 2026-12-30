//! Token-level syntax highlighting for the ral source the TUI shows in its
//! code panels.
//!
//! The language's own lexer (`ral_core::syntax::lexer`) is the definition of
//! what a token is, so the colouring tracks the grammar and needs no second
//! parser.  Whatever happens the rendered text is the input but for its last
//! newline: nothing else is added or dropped, a span only gets a hue from
//! [`super::palette`].

use super::palette::{CODE_KEYWORD, CODE_STRING, CODE_TAG, CODE_VARIABLE, SLATE};
use super::text::fold_styled_lines;
use ral_core::syntax::highlight::{Class, classify};
use ratatui::{
    style::{Color, Style},
    text::Line,
};

/// Highlight `src` as one styled line per source line; a trailing newline makes
/// no last empty one, as with [`str::lines`], so no panel gains a stray row.
///
/// Source that does not lex — the common mid-stream case, an unterminated string
/// or a brace left open — is coloured nowhere rather than guessed at.
pub(super) fn highlight_ral(src: &str) -> Vec<Line<'static>> {
    let slices = classify(src).into_iter();
    fold_styled_lines(
        slices.map(|(text, class)| (text.to_owned(), style(class))),
        false,
    )
}

/// The style one [`Class`] wears.
fn style(class: Class) -> Style {
    let fg = match class {
        Class::Keyword => CODE_KEYWORD,
        Class::String => CODE_STRING,
        Class::Tag => CODE_TAG,
        Class::Variable => CODE_VARIABLE,
        Class::Punct => SLATE,
        Class::Plain => Color::White,
    };
    Style::default().fg(fg)
}

#[cfg(test)]
mod tests;
