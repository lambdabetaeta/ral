//! Turn a string into ral source that re-lexes back to that same string
//! as a single token.
//!
//! Ral's single-quoted strings have no escapes, so a body containing `'`
//! is written hash-bumped: `n` `#`s then `'`, closing only on `'` then
//! `n` `#`s, with neither fence admitted inside the body. These are ral's
//! rules, not POSIX's: `ral-quote` and the value printer quote through this
//! module, while `posix-quote` keeps POSIX semantics so it round-trips with
//! `posix-split`.  A body holding a character the lexer refuses even in
//! quotes (a bidi control) has no raw spelling, so it is double-quoted with
//! that character as a `\u{…}` escape.

use std::borrow::Cow;
use std::fmt::Write as _;

use crate::syntax::ast::{Word, WordLiteral};
use crate::syntax::lexer::{Lexeme, Token, fence_level, is_bidi_control, is_ident, lex};

/// True when `s` lexes as one bare word *and* reads back as the string `s`.
///
/// Bareness is positional — `#` opens a comment only at token start, `:`
/// splits only before whitespace or `]` — so it is settled by lexing
/// rather than by a per-character scan like the lexer's `continues_bare_word`,
/// which would call `#foo`, `...` and `foo:` bare.  `,` is the case
/// lexing cannot settle: it stays inside a word at top level and
/// punctuates inside `[…]`, so it always forces quoting.
///
/// The dual of [`WordLiteral::classify`]: a numeral-shaped string re-reads as
/// its number, so it may go bare only where classification declines it.  The
/// grammar is consulted in this direction alone, never the printer from it.
pub fn is_bare_word(s: &str) -> bool {
    if s.is_empty() || s.contains(',') || WordLiteral::classify(s).is_some() {
        return false;
    }
    let Ok(tokens) = lex(s) else {
        return false;
    };
    let mut significant = tokens.iter().filter(|l| l.token != Token::Eof);
    matches!(
        (significant.next(), significant.next()),
        (Some(Lexeme { token: Token::Word(Word::Plain(w) | Word::Path(w)), .. }), None) if w == s
    )
}

/// Ral source for `s` as a word: bare (borrowed) where it can be, else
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
/// that admits it, or (a body no raw quote can carry) double-quoted with
/// escapes.
pub(crate) fn quoted(s: &str, floor: usize) -> String {
    if s.chars().any(is_bidi_control) {
        let home = if s.starts_with('~') { "\\" } else { "" };
        format!("\"{home}{}\"", escape_for_interpolation(s))
    } else {
        let hashes = "#".repeat(fence_level(s).max(floor));
        format!("{hashes}'{s}'{hashes}")
    }
}

/// `s` escaped for use inside `"…"`; a leading `~` is the caller's concern.
pub fn escape_for_interpolation(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '"' | '$' | '!' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ if is_bidi_control(c) => {
                let _ = write!(out, "\\u{{{:X}}}", u32::from(c));
            }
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
                // A leading `~` in `"…"` is home-rooted; a literal one was not.
                if body.is_empty() && w.starts_with('~') {
                    body.push('\\');
                }
                body.push_str(&escape_for_interpolation(w));
            }
            Token::Word(Word::Tilde(_)) => body.push_str(&run[start..end]),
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
        let payloads: Vec<&Token> = toks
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
            Token::SingleQuoted(s)
            | Token::Word(crate::syntax::ast::Word::Plain(s) | crate::syntax::ast::Word::Path(s)) => {
                s.clone()
            }
            Token::DoubleQuoted(parts) => parts
                .iter()
                .map(|p| match &p.item {
                    StringPart::Literal(s) => s.as_str(),
                    StringPart::Splice(_) => panic!("{src:?} splices"),
                })
                .collect(),
            other => panic!("unexpected token kind for {src:?}: {other:?}"),
        };
        assert_eq!(body, expected, "round-trip failed for source {src:?}");
    }

    // ── is_bare_word ─────────────────────────────────────────────────

    #[test]
    fn bare_word_rejects_tilde_leading() {
        assert!(!is_bare_word("~/foo"));
        assert!(!is_bare_word("~"));
    }

    /// Any other `~` is an ordinary character.
    #[test]
    fn bare_word_accepts_other_tildes() {
        assert!(is_bare_word("a~b"));
        assert!(is_bare_word("~bob"));
    }

    #[test]
    fn bare_word_rejects_metacharacters() {
        for s in [
            "a b", // space
            "a|b", "a$b", "a!b", "a<b", "a>b", "a\"b", "a'b", "a`b", "a(b", "a)b", "a;b", "a^b",
            "a[b", "a]b", "a{b", "a}b", "a,b", // comma (context-sensitive)
        ] {
            assert!(!is_bare_word(s), "{s:?} should not be bare");
        }
    }

    // ── the dual of the numeral grammar ──────────────────────────────

    /// `is_bare_word` consults the numeral grammar: what it claims must be
    /// quoted, what it declines stays bare.
    #[test]
    fn bare_word_consults_the_numeral_grammar() {
        for s in ["007", "3.10", "1.0e300"] {
            assert!(!is_bare_word(s), "{s:?} re-reads as a number");
        }
        for s in ["1e6", "v1.50"] {
            assert!(is_bare_word(s), "{s:?} is not a numeral");
        }
    }

    /// The remaining word literals are the same case.
    #[test]
    fn bare_word_rejects_the_other_word_literals() {
        for s in ["true", "false"] {
            assert!(
                !is_bare_word(s),
                "{s:?} re-reads as a literal, so it must be quoted"
            );
        }
    }

    /// `unit` is not a word literal: `()` is the unit literal, so these
    /// bytes are text like any other word's.
    #[test]
    fn bare_word_keeps_unit() {
        assert!(is_bare_word("unit"));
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
            ("'~x'", "~x"),
            ("'a\nb'", "a\nb"),
        ] {
            let word = one_word(run).unwrap_or_else(|| panic!("{run:?} is one word"));
            let tokens = lex(&word).expect("lex");
            let [
                Lexeme {
                    token: Token::DoubleQuoted(parts),
                    ..
                },
                Lexeme {
                    token: Token::Eof, ..
                },
            ] = tokens.as_slice()
            else {
                panic!("{run:?} -> {word:?} is not one string: {tokens:?}");
            };
            let spelled: String = parts
                .iter()
                .map(|p| match &p.item {
                    StringPart::Literal(s) => s.as_str(),
                    StringPart::Splice(_) => panic!("{word:?} splices"),
                })
                .collect();
            assert_eq!(spelled, text, "{run:?} -> {word:?}");
        }
    }

    // ── lexer round-trips ────────────────────────────────────────────

    /// The whole corpus is load-bearing: `lex_round_trip` accepts only a
    /// single quoted or `Plain`/`Path` token, so any input whose
    /// emission is left bare (`$HOME`, `a!b`, `~foo`, …) lexes as some
    /// other token kind and fails here.  Trim it and that cover is lost.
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
            // Raw bodies keep line breaks and C0/DEL bytes verbatim.
            "a\nb",
            "a\rb",
            "a\r\nb",
            "\n",
            "a\tb",
            "a\u{1}b",
            "a\u{7f}b",
            "a\0b",
            // Positional metacharacters, invisible to a per-char scan.
            "#foo",    // leading `#` opens a comment
            "#f.txt#", // emacs backup name
            "foo:",    // trailing `:` splits off a Colon
            "...",     // a spread token
            ":",       // a bare Colon
            "?x",      // `?` is its own token
            "&x",      // a leading `&` is refused
            // Numeral- and literal-shaped: lexing alone would leave these
            // bare, and they would come back as values rather than text.
            "007",
            "3.10",
            "1.0e300",
            "-0",
            ".5",
            "true",
            // Refused raw even in quotes, so spelled as a `\u{…}` escape.
            "a\u{202E}b",
            "\u{2066}it's\u{2069}",
            "~\u{202A}",
            "a\u{202E}$x!\"\n",
        ] {
            let src = quote_word(input);
            lex_round_trip(&src, input);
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

    /// The round trip the emission exists for, read at the grammar rather
    /// than the lexer: whatever `quote_word` leaves bare must be a word the
    /// numeral grammar declines, or the emitted source would name a value
    /// instead of this text.
    #[test]
    fn a_bare_emission_is_never_a_literal() {
        for input in [
            "hello",
            "hello.txt",
            "007",
            "3.10",
            "1.0e300",
            "-0",
            "1e6",
            "0x10",
            "true",
            "unit",
            "v1.50",
            "9223372036854775808",
        ] {
            if quote_word(input) == input {
                assert!(
                    WordLiteral::classify(input).is_none(),
                    "{input:?} was emitted bare but reads back as a literal"
                );
            }
        }
    }

    #[test]
    fn bare_word_rejects_positional_metacharacters() {
        for s in ["#foo", "#f.txt#", "foo:", "...", ":", "?x", "&x"] {
            assert!(!is_bare_word(s), "{s:?} must not be treated as bare");
        }
    }

    #[test]
    fn bare_word_keeps_embedded_colon() {
        assert!(is_bare_word("host:5432"));
    }

    #[test]
    fn bare_word_keeps_query_urls_and_windows_paths() {
        assert!(is_bare_word("https://h/p?a=1&b=2"));
        assert!(is_bare_word(r"C:\Users\me"));
        assert!(is_bare_word(r"\\server\share"));
    }
}
