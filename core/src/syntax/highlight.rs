//! Syntax highlighting from lexer tokens.

use super::is_keyword;
use crate::syntax::lexer::{Lexeme, Token, lex};
use std::ops::Range;

/// The classes a highlighter distinguishes.
///
/// Punctuation and operators share [`Class::Punct`]. Uncoloured tokens,
/// including separators, redirects, and `$[…]`, are [`Class::Plain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Keyword,
    String,
    Tag,
    Variable,
    Punct,
    Plain,
}

/// `src` cut into slices, each of one class: together they are `src` exactly.
/// What is between tokens, white space or a comment, is [`Class::Plain`], as is
/// the whole of a source that does not lex.
pub fn classify(src: &str) -> Vec<(&str, Class)> {
    let mut slices = Vec::new();
    let mut at = 0;
    for Lexeme { token, span } in &lex(src).unwrap_or_default() {
        let Range { start, end } = span.range();
        if start == end {
            continue;
        }
        slices.push((&src[at..start], Class::Plain));
        slices.push((&src[start..end], class(token)));
        at = end;
    }
    slices.push((&src[at..], Class::Plain));
    slices.retain(|(text, _)| !text.is_empty());
    slices
}

fn class(tok: &Token<'_>) -> Class {
    match tok {
        Token::SingleQuoted(_) | Token::DoubleQuoted(_) => Class::String,
        Token::Variable { .. } => Class::Variable,
        Token::Tag(_) => Class::Tag,
        Token::LBrace
        | Token::RBrace
        | Token::LBracket
        | Token::RBracket
        | Token::LParen
        | Token::RParen
        | Token::Comma
        | Token::Pipe
        | Token::Colon
        | Token::Spread
        | Token::Caret
        | Token::Question
        | Token::Bang
        | Token::Op(_) => Class::Punct,
        _ => match tok.as_plain_word() {
            Some(word) if is_keyword(word) => Class::Keyword,
            _ => Class::Plain,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slices_are_the_source_and_name_its_tokens() {
        let slices = |src| -> Vec<(&str, Class)> {
            let slices = classify(src);
            let whole: String = slices.iter().map(|(text, _)| *text).collect();
            assert_eq!(whole, src);
            slices
        };
        assert_eq!(
            slices("if $c { echo 'héllo 😀' } # é"),
            [
                ("if", Class::Keyword),
                (" ", Class::Plain),
                ("$c", Class::Variable),
                (" ", Class::Plain),
                ("{", Class::Punct),
                (" ", Class::Plain),
                ("echo", Class::Plain),
                (" ", Class::Plain),
                ("'héllo 😀'", Class::String),
                (" ", Class::Plain),
                ("}", Class::Punct),
                (" # é", Class::Plain),
            ]
        );
        for lexed in [
            "  # lead\n echo a  \n",
            "let x = \"a !{echo é} b $y[k] $[1 + 2] c\"",
            "[`ok: 1, `err: { |e| return $e }] | cat > out",
        ] {
            assert!(slices(lexed).len() > 1, "{lexed:?} lexes");
        }
        let unlexed = "let x = 'unterminated";
        assert_eq!(slices(unlexed), [(unlexed, Class::Plain)]);
        assert_eq!(slices(""), []);
    }
}
