//! Turn a string into ral source that re-lexes back to that same string
//! as a single token.
//!
//! Ral's single-quoted strings have no escapes, so a body containing `'`
//! is written hash-bumped: `n` `#`s then `'`, closing only on `'` then
//! `n` `#`s, with neither fence admitted inside the body. A string with a
//! character a terminal acts on ([`is_hidden`]) is double-quoted, that
//! character escaped.

use std::borrow::Cow;

use crate::path::{Abbrev, Base};
use crate::syntax::ast::Word;
use crate::syntax::lexer::{
    Lexeme, StringPart, Token, fence_level, is_bidi_control, is_ident, is_ident_cont, lex,
};
use crate::syntax::numeral;

/// True when `s` lexes as one bare word *and* reads back as the string `s`.
///
/// Token boundaries are checked by lexing. A comma forces quoting because
/// it is punctuation inside `[…]` even when it lexes within a word at the
/// top level, and `true` and `false` are Booleans.
fn is_bare_word(s: &str) -> bool {
    s.parse::<bool>().is_err()
        && lexes_as(
            s,
            |w| matches!(w, Word::Plain(w) | Word::Path(w) if *w == s),
        )
}

/// Whether `s`, bare, is one word naming the `~` or `xdg:` path it spells.
pub fn is_abbrev_word(s: &str) -> bool {
    lexes_as(
        s,
        |w| matches!(w, Word::Abbrev(path) if path.to_literal() == s),
    )
}

/// Whether `s` lexes as one word that `reads` accepts, in brackets too.
fn lexes_as(s: &str, reads: impl Fn(&Word<'_>) -> bool) -> bool {
    if s.contains(',') {
        return false;
    }
    let Ok(tokens) = lex(s) else {
        return false;
    };
    let mut significant = tokens.iter().filter(|l| l.token != Token::Eof);
    matches!(
        (significant.next(), significant.next()),
        (Some(Lexeme { token: Token::Word(w), .. }), None) if reads(w)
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

/// `s` within a sentence: bare where it is one plain word, else in double quotes with all that a
/// terminal would not show as itself escaped, so that it cannot pass for the sentence.
pub fn in_sentence(s: &str) -> String {
    if is_bare_word(s) {
        s.into()
    } else {
        format!("{s:?}")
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
        format!("\"{}\"", escape_for_interpolation(s))
    } else {
        let hashes = "#".repeat(fence_level(s).max(floor));
        format!("{hashes}'{s}'{hashes}")
    }
}

/// `s` as an argument that ral and the other shells read alike.
///
/// Double-quoted if it holds a `'` or a hidden character; only then does
/// another shell read a `!`, a backtick or a `\u{…}` in it otherwise.
pub fn quoted_any(s: &str) -> String {
    let double = || format!("\"{}\"", escape_for_interpolation(s));
    (s.contains('\'').then(double)).unwrap_or_else(|| quoted(s, 0))
}

/// A character a terminal acts on instead of showing.
pub fn is_hidden(c: char) -> bool {
    is_bidi_control(c)
        || matches!(c, '\u{2028}' | '\u{2029}')
        || (c.is_control() && !matches!(c, '\n' | '\t'))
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

/// `s` escaped for use inside `"…"`.
fn escape_for_interpolation(s: &str) -> String {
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

/// Touching atoms as one `"…"` of the text they spell together; `None` where
/// one has no spelling there, or two would read as something else.
pub(crate) fn one_word<'a>(atoms: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let pieces: Vec<_> = atoms.into_iter().map(pieces).collect::<Option<_>>()?;
    let mut pieces = pieces.concat();
    pieces.retain(|piece| !piece.is_empty());
    let followers = pieces.iter().skip(1).map(String::as_str).chain([""]);
    let body: String = pieces
        .iter()
        .zip(followers)
        .map(|(piece, next)| before(piece, next))
        .collect::<Option<_>>()?;
    (!body.contains('\n')).then(|| format!("\"{body}\""))
}

/// The texts and splices of `atom`, each as it is written inside `"…"`.
fn pieces(atom: &str) -> Option<Vec<String>> {
    let text = |s: &str| printable(&escape_for_interpolation(s));
    // A plain word, or one such as `[a-z]` or `{0}` that the lexer splits.
    let is_text = |lexeme: &Lexeme<'_>| {
        matches!(
            lexeme.token,
            Token::Word(Word::Plain(_) | Word::Path(_))
                | Token::LBracket
                | Token::RBracket
                | Token::LBrace
                | Token::RBrace
                | Token::Comma
                | Token::Eof
        )
    };
    let tokens = lex(atom).ok()?;
    Some(match (&tokens[0].token, &tokens[1].token) {
        _ if tokens.iter().all(is_text) && !atom.contains(char::is_whitespace) => vec![text(atom)],
        (Token::SingleQuoted(body), Token::Eof) => vec![text(body)],
        (Token::DoubleQuoted(parts), Token::Eof) => parts
            .iter()
            .map(|part| {
                let written = &atom[part.span?.range()];
                Some(match part.item {
                    StringPart::Literal(_) => printable(written),
                    StringPart::Splice(_) => written.into(),
                })
            })
            .collect::<Option<_>>()?,
        (
            Token::Word(Word::Abbrev(Abbrev {
                base: Base::Home,
                suffix,
            })),
            Token::Eof,
        ) => vec!["!{home}".into(), text(suffix.as_deref().unwrap_or(""))],
        (Token::Bang, inner) if *inner != Token::LBrace => vec![format!("!{{{atom}}}")],
        (Token::Bang | Token::Variable { .. } | Token::Expr(_), _) => vec![atom.into()],
        _ => return None,
    })
}

/// `piece` as it is written before `next`: a name that `next` would lengthen
/// is closed, as `$(x)`, and nothing else can be.
fn before(piece: &str, next: &str) -> Option<String> {
    let name = piece.strip_prefix('$').filter(|name| is_ident(name));
    if let Some(name) = name
        && next.starts_with(|c| c == '[' || is_ident_cont(c))
    {
        return Some(format!("$({name})"));
    }
    let takes_a_key =
        piece.starts_with("!{") || (piece.starts_with('$') && !piece.starts_with("$("));
    let lengthened =
        (takes_a_key && next.starts_with('[')) || (piece.ends_with('!') && next.starts_with('{'));
    (!lengthened).then(|| piece.to_owned())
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

    /// The parts a `"…"` reads as, literals that meet made one.
    fn read(word: &str) -> Vec<(bool, String)> {
        let tokens = lex(word).unwrap_or_else(|e| panic!("{word}: {e:?}"));
        let Token::DoubleQuoted(parts) = &tokens[0].token else {
            panic!("{word} is no string");
        };
        fused(parts.iter().map(|part| match &part.item {
            StringPart::Literal(text) => (false, text.to_string()),
            // `$x` and `$(x)` are one splice.
            StringPart::Splice(_) => {
                let written = &word[part.span.unwrap().range()];
                (true, written.replace(['(', ')'], ""))
            }
        }))
    }

    fn fused(parts: impl Iterator<Item = (bool, String)>) -> Vec<(bool, String)> {
        let mut all: Vec<(bool, String)> = Vec::new();
        for (splice, text) in parts {
            match all.last_mut() {
                Some((false, before)) if !splice => before.push_str(&text),
                _ => all.push((splice, text)),
            }
        }
        all
    }

    /// Whatever touches, the one word offered is its atoms' text, or none is.
    #[test]
    fn one_word_never_offers_another_text() {
        let atoms = [
            "a",
            "-",
            "007",
            "~",
            "~/d",
            r"C:\t",
            "''",
            "'y'",
            "'-y'",
            "'[0]'",
            "'{f}'",
            "'!'",
            "'$x'",
            "'a\nb \"\\'",
            "\"\"",
            "\"y\"",
            "\"!\"",
            "\"[0]\"",
            "\"{f}\"",
            "\"\\$\"",
            "\"$x\"",
            "\"a\\n$x[0]\"",
            "\"$x-\"",
            "$x",
            "$(x)",
            "$x[k]",
            "$[1]",
            "!{f}",
            "!{f}[k]",
            "!$x",
            "!$x[k]",
            "[0]",
            "{f}",
        ];
        let alone = |atom: &str| read(&one_word([atom]).unwrap_or_else(|| panic!("{atom}")));
        for a in atoms {
            for b in atoms {
                for c in atoms {
                    if let Some(word) = one_word([a, b, c]) {
                        let apart = fused([a, b, c].into_iter().flat_map(alone));
                        assert_eq!(read(&word), apart, "{a}{b}{c}: {word}");
                    }
                }
            }
        }
    }

    /// Any text is printed as itself, and two strings that touch are offered as
    /// their one text.
    #[test]
    fn random_text_prints_and_joins_as_itself() {
        let alphabet: Vec<char> = "ax0-~/$!{}[]()\"'#\\ \n\r\0\u{202E}".chars().collect();
        let mut rng = fastrand::Rng::with_seed(4);
        let mut draw = || -> String {
            let length = rng.usize(0..7);
            (0..length)
                .map(|_| *rng.choice(&alphabet).unwrap())
                .collect()
        };
        let mut joins = 0;
        for _ in 0..50_000 {
            let (u, v) = (draw(), draw());
            lex_round_trip(&quote_word(&u), &u);
            lex_round_trip(&format!("\"{}\"", escape_for_interpolation(&u)), &u);
            let strings = [&u, &v].map(|body| format!("\"{body}\""));
            let whole = |s: &String| lex(s).is_ok_and(|t| t[0].span.range() == (0..s.len()));
            if strings.iter().all(whole)
                && let Some(word) = one_word(strings.iter().map(String::as_str))
            {
                joins += 1;
                let apart = fused(strings.iter().flat_map(|s| read(s)));
                assert_eq!(read(&word), apart, "{strings:?}: {word}");
            }
        }
        assert!(joins > 1000, "{joins}");
    }

    #[test]
    fn one_word_is_offered_as_a_person_would_write_it() {
        for (atoms, word) in [
            (&["$d", "/x"][..], Some("\"$d/x\"")),
            (&["$x", "'y'"], Some("\"$(x)y\"")),
            (&["\"US$x\"", "'[0]'"], Some("\"US$(x)[0]\"")),
            (&["~/", "$d", "'/a b'"], Some("\"!{home}/$d/a b\"")),
            (&["!$r[k]", "'a'"], Some("\"!{!$r[k]}a\"")),
            (&["$x", "''", "'y'"], Some("\"$(x)y\"")),
            (
                &[r#""\e[31m""#, "$x", r#""\e[0m""#],
                Some(r#""\e[31m$x\e[0m""#),
            ),
            (&["'a\n\tb'", "$x"], Some(r#""a\n\tb$x""#)),
            (&["-j", "!{\n  f\n}"], None),
            (&["[a-z]", "*.txt"], Some("\"[a-z]*.txt\"")),
            (&["foo[k]", "a"], Some("\"foo[k]a\"")),
            (&["'a'[k]", "a"], None),
            (&[r"[\t]", "a"], Some(r#""[\\t]a""#)),
            (&["[~]", "a"], None),
            (&["a", "...[]"], None),
            (&["stash@", "{0}"], Some("\"stash@{0}\"")),
            (&["{ echo a }", "else"], None),
            (&["{ echo $x }", "a"], None),
            (&["(1+2)", "'a'"], None),
            (&["\"!\"", "\"{f}\""], None),
            (&["!{f}", "'[0]'"], None),
            (&["$x[0]", "\"[1]\""], None),
            (&["2>&1", "x"], None),
            (&["xdg:config/", "$x"], None),
            (&["foo", "['a']"], None),
        ] {
            assert_eq!(
                one_word(atoms.iter().copied()).as_deref(),
                word,
                "{atoms:?}"
            );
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
            ("~\u{1b}", "\"~\\u{1B}\""),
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

    /// ral and a POSIX shell read one word, and the same.
    #[test]
    fn a_word_quoted_any_shell_reads_back_in_each() {
        for s in [
            "",
            "a b",
            "/x$HOME",
            r#"a"b"#,
            "it's",
            r#"it's $1 "\ "#,
            "`a`!",
            "#'",
            "~/a",
        ] {
            let spelling = quoted_any(s);
            lex_round_trip(&spelling, s);
            assert_eq!(
                shlex::split(&spelling),
                Some(vec![s.to_owned()]),
                "{spelling}"
            );
        }
    }
}
