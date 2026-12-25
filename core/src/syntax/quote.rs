//! Turn a string into ral source that re-lexes back to that same string
//! as a single token.
//!
//! Ral's single-quoted strings have no escapes, so a body containing `'`
//! is written hash-bumped: `n` `#`s then `'`, closing only on `'` then
//! `n` `#`s, with neither fence admitted inside the body. A string with a
//! character a terminal acts on ([`is_hidden`]) is double-quoted, that
//! character escaped.

use std::borrow::Cow;

use crate::syntax::ast::Word;
use crate::syntax::lexer::{Lexeme, Token, fence_level, is_bidi_control, is_ident, lex};
use crate::syntax::numeral;

/// True when `s` lexes as one bare word *and* reads back as the string `s`.
///
/// Token boundaries are checked by lexing. A comma forces quoting because
/// it is punctuation inside `[…]` even when it lexes within a word at the
/// top level, and `true` and `false` are Booleans.
fn is_bare_word(s: &str) -> bool {
    if s.is_empty() || s.contains(',') || s.parse::<bool>().is_ok() {
        return false;
    }
    let Ok(tokens) = lex(s) else {
        return false;
    };
    let mut significant = tokens.iter().filter(|l| l.token != Token::Eof);
    matches!(
        (significant.next(), significant.next()),
        (Some(Lexeme { token: Token::Word(Word::Plain(w) | Word::Path(w)), .. }), None)
            if *w == s
    )
}

/// Whether `s`, bare at the head of a statement, names a program: there a word
/// shaped like a number is a value.
pub fn heads_command(s: &str) -> bool {
    is_bare_word(s) && numeral::shape(s).is_none()
}

/// Ral source for `s` as an argument: bare (borrowed) where it can be, else
/// [`quoted`].
pub fn quote_word(s: &str) -> Cow<'_, str> {
    if is_bare_word(s) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(quoted(s, 0))
    }
}

/// Ral source for `s` as a record or map label: bare when an identifier,
/// else [`quoted`] with at least `floor` hashes.
pub(crate) fn quote_label(s: &str, floor: usize) -> Cow<'_, str> {
    if is_ident(s) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(quoted(s, floor))
    }
}

/// `s` single-quoted behind the smallest fence of at least `floor` hashes
/// that admits it, or (a body with a hidden character) double-quoted with
/// escapes.
pub fn quoted(s: &str, floor: usize) -> String {
    if s.chars().any(is_hidden) {
        format!("\"{}\"", escape_head(s))
    } else {
        let hashes = "#".repeat(fence_level(s).max(floor));
        format!("{hashes}'{s}'{hashes}")
    }
}

/// A character a terminal acts on instead of showing.
pub fn is_hidden(c: char) -> bool {
    is_bidi_control(c) || (c.is_control() && !matches!(c, '\n' | '\t'))
}

/// The escape that spells a hidden character.
fn escape(c: char) -> String {
    match c {
        '\r' => "\\r".into(),
        c => format!("\\u{{{:X}}}", u32::from(c)),
    }
}

/// `s` on one line of a terminal, what would break or act on it spelled out.
pub fn printable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            _ if is_hidden(c) => out.push_str(&escape(c)),
            _ => out.push(c),
        }
    }
    out
}

/// [`escape_for_interpolation`] at the head of a `"…"`, where an abbreviation
/// would be read.
fn escape_head(s: &str) -> String {
    let body = escape_for_interpolation(s);
    if s.starts_with('~') {
        format!("\\{body}")
    } else if s.starts_with("xdg:") {
        format!("\\x78{}", &body[1..])
    } else {
        body
    }
}

/// `s` escaped for use inside `"…"`; its head is the caller's concern.
pub fn escape_for_interpolation(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '"' | '$' | '!' => {
                out.push('\\');
                out.push(c);
            }
            _ if is_hidden(c) => out.push_str(&escape(c)),
            _ => out.push(c),
        }
    }
    out
}

/// `run` re-spelled as one `"…"`: literal text escaped, an interpolation's
/// body inlined, splices and bracketed interiors copied as written.  A dup
/// (`2>&1`) is no word, so a run it opens has no one-word reading.
pub(crate) fn one_word(run: &str) -> Option<String> {
    let tokens = lex(run).ok()?;
    if matches!(
        tokens.first(),
        Some(Lexeme {
            token: Token::StderrToStdout,
            ..
        })
    ) {
        return None;
    }
    let mut body = String::new();
    let mut depth = 0usize;
    for (i, Lexeme { token, span }) in tokens.iter().enumerate() {
        let (start, end) = (span.start as usize, span.end as usize);
        let next = tokens.get(i + 1).map_or(end, |l| l.span.start as usize);
        match token {
            _ if depth > 0 => body.push_str(&run[start..next]),
            Token::Word(Word::Plain(w) | Word::Path(w)) | Token::SingleQuoted(w) => {
                // At the head of a `"…"` an abbreviation is read; in a literal it was text.
                body.push_str(&if body.is_empty() {
                    escape_head(w)
                } else {
                    escape_for_interpolation(w)
                });
            }
            Token::Word(Word::Abbrev(_)) => body.push_str(&run[start..end]),
            Token::DoubleQuoted(_) => body.push_str(&run[start + 1..end - 1]),
            _ => body.push_str(&run[start..next]),
        }
        match token {
            Token::LBrace | Token::LBracket => depth += 1,
            Token::RBrace | Token::RBracket => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Some(format!("\"{body}\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::lexer::{StringPart, Token, lex};

    fn lex_round_trip(src: &str, expected: &str) {
        let toks = lex(src).expect("lex");
        let payloads: Vec<&Token<'_>> = toks
            .iter()
            .map(|l| &l.token)
            .filter(|t| **t != Token::Eof)
            .collect();
        assert_eq!(
            payloads.len(),
            1,
            "expected one non-Eof token, got {payloads:?} from {src:?}"
        );
        let body = match payloads[0] {
            Token::SingleQuoted(s) | Token::Word(Word::Plain(s) | Word::Path(s)) => {
                Cow::Borrowed(*s)
            }
            Token::DoubleQuoted(parts) => Cow::Owned(
                parts
                    .iter()
                    .map(|p| match &p.item {
                        StringPart::Literal(s) => s.as_ref(),
                        StringPart::Splice(_) => panic!("{src:?} splices"),
                    })
                    .collect(),
            ),
            other => panic!("unexpected token kind for {src:?}: {other:?}"),
        };
        assert_eq!(body, expected, "round-trip failed for source {src:?}");
    }

    /// A word is bare when it lexes to itself, as text and as one word.
    #[test]
    fn a_word_is_bare_when_it_reads_back_as_text() {
        for s in [
            "a~b",
            "~bob",
            "unit",
            "007",
            "-0",
            "3.10",
            "1.0e300",
            "v1.50",
            "host:5432",
            "https://h/p?a=1&b=2",
            r"C:\Users\me",
            r"\\server\share",
        ] {
            assert!(is_bare_word(s), "{s:?}");
        }
        for s in [
            // Home and the Booleans.
            "~", "~/foo", "true", "false", // Metacharacters, anywhere or at one end.
            "a b", "a|b", "a$b", "a!b", "a<b", "a>b", "a\"b", "a'b", "a`b", "a(b", "a)b", "a;b",
            "a^b", "a[b", "a]b", "a{b", "a}b", "a,b", "#foo", "foo:", "...", ":", "?x", "&x",
        ] {
            assert!(!is_bare_word(s), "{s:?}");
        }
    }

    // ── one_word ─────────────────────────────────────────────────────

    /// `one_word` re-spells a run of touching atoms as one `"…"` that lexes
    /// back to a single literal of the text the atoms spell together.
    #[test]
    fn one_word_relexes_as_one_literal_of_the_same_text() {
        for (run, text) in [
            ("foo", "foo"),
            ("a'b c'd", "ab cd"),
            ("'$x !y \\ \"'", "$x !y \\ \""),
            ("'~/x'", "~/x"),
            ("'a\nb'", "a\nb"),
        ] {
            let word = one_word(run).unwrap_or_else(|| panic!("{run:?} is one word"));
            assert!(word.starts_with('"'), "{word:?}");
            lex_round_trip(&word, text);
        }
    }

    // ── lexer round-trips ────────────────────────────────────────────

    /// Each emission must lex as one string, plain word, or path token.
    #[test]
    fn lex_round_trips_for_assorted_inputs() {
        for input in [
            "hello",
            "hello.txt",
            "path/to/file",
            "a b.txt",
            "$HOME",
            "a!b",
            "a&b",
            "~foo",
            "it's.txt",
            "a'#b",
            "a#'b",
            "a'#b#'c",
            "#'",
            "'#",
            "日本語",
            "",
            // Raw bodies keep newlines and tabs verbatim.
            "a\nb",
            "\n",
            "a\tb",
            // Hidden characters, escaped.
            "a\rb",
            "a\r\nb",
            "a\u{1}b",
            "a\0b",
            // Positional metacharacters, invisible to a per-char scan.
            "#foo",    // leading `#` opens a comment
            "#f.txt#", // emacs backup name
            "foo:",    // trailing `:` splits off a Colon
            "...",     // a spread token
            ":",       // a bare Colon
            "?x",      // `?` is its own token
            "&x",      // a leading `&` is refused
            // Shaped like numbers, and a Boolean.
            "007",
            "3.10",
            "1.0e300",
            "-0",
            ".5",
            "true",
            // Bidi controls, refused raw even in quotes.
            "a\u{202E}b",
            "\u{2066}it's\u{2069}",
            "~\u{202A}",
            "a\u{202E}$x!\"\n",
        ] {
            let src = quote_word(input);
            lex_round_trip(&src, input);
        }
    }

    /// A hidden character is escaped, between double quotes where newline and
    /// tab stay raw.
    #[test]
    fn a_hidden_character_is_spelled_out() {
        for (s, spelling) in [
            ("a\u{1b}b\n\tc", "\"a\\u{1B}b\n\tc\""),
            ("\u{7}\n", "\"\\u{7}\n\""),
            ("\u{8}\t", "\"\\u{8}\t\""),
            ("\u{7f}\n\t", "\"\\u{7F}\n\t\""),
            ("\u{9b}2J\n", "\"\\u{9B}2J\n\""),
            ("a\r\n\tb", "\"a\\r\n\tb\""),
            ("~\u{1b}", "\"\\~\\u{1B}\""),
        ] {
            assert_eq!(quote_word(s), spelling, "{s:?}");
            lex_round_trip(spelling, s);
        }
    }

    #[test]
    fn a_printable_name_is_one_line_that_shows_every_character() {
        for (s, shown) in [
            ("a b~界", "a b~界"),
            ("x\u{1b}[2J", r"x\u{1B}[2J"),
            ("a\nb\tc\rd", r"a\nb\tc\rd"),
            ("\u{9b}\u{202e}", r"\u{9B}\u{202E}"),
        ] {
            assert_eq!(printable(s), shown, "{s:?}");
        }
    }

    /// A raw quote stands behind the fence the body needs, raised to the
    /// floor, and relexes to the body.
    #[test]
    fn a_raw_quote_takes_the_least_fence_above_its_floor() {
        for body in ["", "plain", "it's", "a#'b", "a'#b#'c", "#'", "'#"] {
            for floor in 0..=4 {
                let spelling = quoted(body, floor);
                let level = spelling.bytes().take_while(|&b| b == b'#').count();
                assert_eq!(level, fence_level(body).max(floor), "{spelling:?}");
                lex_round_trip(&spelling, body);
            }
        }
        assert_eq!(quoted("a#'b", 0), "##'a#'b'##");
    }
}
