//! The words of a syntax error: the parser returns on any input, and what it
//! says has a position and shows no compiler internals.  `tests/reject/parse-*`
//! pins the wording.

use ral_core::source::{Source, SourceFile, SourceOrigin};
use ral_core::syntax::parser::{ParseError, parse};

/// Marks of an unintended `Debug` print, and names no reader of ral knows.
const JARGON: [&str; 12] = [
    "ParseError {",
    "LexError {",
    "LexErrorKind::",
    "Token::",
    "Word::",
    "StringPart::",
    "Ast::",
    "Variant(",
    "called `Option::unwrap",
    "deref form",
    "deref in expression",
    "IDENT",
];

/// The report `err` draws against `src`, as stderr shows it.
fn rendered(src: &str, err: &ParseError) -> String {
    let source = Source::from_text(
        SourceOrigin::File(SourceFile::new("fuzz.ral").expect("UTF-8")),
        src,
    );
    err.report(&source).render(&source)
}

/// `src` parses, or is refused in words with a position and no jargon.
fn answers_in_prose(src: &str) {
    let Err(err) = parse(src) else {
        return;
    };
    assert!(
        !err.message.is_empty() && err.span.is_some(),
        "{src:?}: {err:?}"
    );
    let report = rendered(src, &err);
    for word in JARGON {
        assert!(
            !err.message.contains(word) && !report.contains(word),
            "{word:?} in the report on {src:?}:\n{report}"
        );
    }
}

fn soup(rng: &mut fastrand::Rng, pieces: &[&str], most: usize) -> String {
    (0..rng.usize(0..most))
        .map(|_| pieces[rng.usize(0..pieces.len())])
        .collect()
}

#[test]
fn random_input_is_answered_in_prose() {
    let ascii: Vec<String> = (' '..='~').map(String::from).collect();
    let mut chars: Vec<&str> = ascii.iter().map(String::as_str).collect();
    chars.extend([
        "\n",
        "\t",
        "\r",
        "\0",
        "\u{1}",
        "\u{7F}",
        "\u{202E}",
        "\u{2066}",
        "é",
        "日",
        "\u{1F600}",
    ]);
    // Keywords, operators, openers and partial constructs reach the parser
    // more often than characters do.
    let tokens: Vec<&str> =
        "let return if elsif else case true try guard within grant audit x foo \
         bar123 _ name-with-dash = == != < > <= >= + - * / % && || not { } [ ] ( ) () | ? & ; \
         \" ' \"foo\" 'foo' #' ##' '# '' $ $x $(name) $[1+2] !{cmd} \"$x\" \"!{x}\" \\n \\x41 \
         \\u{41} \\z \\x \\u{} >> 2> >& 2>&1 >~ ... , : :: `ok `err"
            .split_whitespace()
            .chain([" ", " ", " ", "\n", "\t"])
            .collect();
    for seed in 0..512 {
        let mut rng = fastrand::Rng::with_seed(seed);
        answers_in_prose(&soup(&mut rng, &chars, 96));
        answers_in_prose(&soup(&mut rng, &tokens, 24));
    }
}

#[test]
fn a_run_of_openers_or_closers_is_answered_in_prose() {
    for piece in [
        "{",
        "[",
        "$[(",
        "}",
        "{[",
        "]}",
        "!{",
        "\"!{",
        "$[",
        "$(",
        "#",
        "\\",
        "$ | ? & < > ",
        "case $x [`a: {|p| ",
    ] {
        answers_in_prose(&piece.repeat(200));
        answers_in_prose(&format!("\"{}", piece.repeat(200)));
    }
}

/// Nested forms inside interpolated strings retain outer-source offsets.
#[test]
fn nested_stream_error_spans_point_into_the_outer_source() {
    for (src, says, offender, position) in [
        (
            "echo \"aaa !{return $[1 2]} bbb\"",
            "expected an operator",
            "2",
            ":1:24",
        ),
        (
            "let m = [a: 1]\necho \"xx $m[a b] yy\"",
            "expected `]`",
            "b",
            ":2:15",
        ),
    ] {
        let err = parse(src).expect_err(src);
        assert!(err.message.contains(says), "{}", err.message);
        assert_eq!(&src[err.span.expect("a span").range()], offender);
        assert!(
            rendered(src, &err).contains(position),
            "{}",
            rendered(src, &err)
        );
    }
}
