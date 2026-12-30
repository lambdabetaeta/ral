use super::*;
use crate::syntax::ast::{Options, ScopeAst};
use crate::syntax::{Elem, Keyed, NESTING_DEPTH_LIMIT, nesting_too_deep_message};

// ── Trees, written as s-expressions ─────────────────────────────────

fn each<T>(items: &[T], sep: &str, shown: impl Fn(&T) -> String) -> String {
    items.iter().map(shown).collect::<Vec<_>>().join(sep)
}

fn stmts(body: &[Stmt<'_>]) -> String {
    each(body, "; ", |s| shape(&s.item))
}

fn options(opts: &Options<'_>) -> String {
    each(opts, ", ", |(name, v)| {
        format!("{name}: {}", shape(&v.item))
    })
}

fn word(word: &Word<'_>) -> String {
    match word {
        Word::Plain(s) => (*s).into(),
        Word::Path(s) => format!("path:{s}"),
        Word::Abbrev(path) => path.to_literal(),
    }
}

fn operand(operand: &Operand<'_>) -> String {
    match operand {
        Operand::Arg(Elem::Single(a)) => format!(" {}", shape(&a.item)),
        Operand::Arg(Elem::Spread(a)) => format!(" ...{}", shape(&a.item)),
        Operand::Redirect(r) => redirect(r),
    }
}

fn redirect(redirect: &Redirect<Ast<'_>>) -> String {
    match redirect {
        Redirect::Stdin(StdinSource::File(t)) => format!(" < {}", shape(t)),
        Redirect::Stdin(StdinSource::Here(t)) => format!(" << {}", shape(t)),
        Redirect::Stdout(mode, t) => format!(" {}> {}", <&str>::from(mode), shape(t)),
        Redirect::Stderr(mode, t) => format!(" {} 2> {}", <&str>::from(mode), shape(t)),
        Redirect::StderrToStdout => " 2>&1".into(),
    }
}

/// `ast` without its spans. A call is `(head args…)`, its head in `<…>` when
/// it is a value; quoted text is quoted and a word is not.
fn shape(ast: &Ast<'_>) -> String {
    match ast {
        Ast::Word(w) => word(w),
        Ast::Bool(b) => b.to_string(),
        Ast::Int(n) => n.to_string(),
        Ast::Float(x) => x.to_string(),
        Ast::Literal(s) => format!("{s:?}"),
        Ast::Variable(name) => format!("${name}"),
        Ast::Unit => "()".into(),
        Ast::Let { pattern, value } => format!("(let {} {})", pattern.item, shape(&value.item)),
        Ast::Return(None) => "(return)".into(),
        Ast::Return(Some(v)) => format!("(return {})", shape(&v.item)),
        Ast::Call { head, operands } => {
            let head = match &head.item {
                Head::Bare(s) => (*s).into(),
                Head::Program { text, .. } => format!("^{}", shape(&text.item)),
                Head::Value(v) => format!("<{}>", shape(v)),
            };
            format!("({head}{})", each(operands, "", operand))
        }
        Ast::Redirected { stage, redirects } => {
            format!("[{}{}]", shape(&stage.item), each(redirects, "", redirect))
        }
        Ast::Scope(op) => match op {
            ScopeAst::Try {
                codes,
                body,
                handler,
            } => {
                let form = codes.as_ref().map_or_else(
                    || "try".to_owned(),
                    |codes| format!("exits {}", shape(&codes.item)),
                );
                format!("({form} {} {})", shape(&body.item), shape(&handler.item))
            }
            ScopeAst::Guard {
                acquire,
                body,
                release,
            } => format!(
                "(guard {} {} {})",
                shape(&acquire.item),
                shape(&body.item),
                shape(&release.item)
            ),
            ScopeAst::Within { opts, body } => {
                format!("(within [{}] {})", options(opts), shape(&body.item))
            }
            ScopeAst::Grant { caps, body } => {
                format!("(grant [{}] {})", options(caps), shape(&body.item))
            }
            ScopeAst::Audit { body } => format!("(audit {})", shape(&body.item)),
            ScopeAst::Spawn { title, body } => {
                let title = title
                    .as_ref()
                    .map_or_else(|| "_".into(), |t| shape(&t.item));
                format!("(spawn {title} {})", shape(&body.item))
            }
            ScopeAst::Gather { body } => format!("(gather {})", shape(&body.item)),
            ScopeAst::Use { path } => format!("(use {})", shape(&path.item)),
        },
        Ast::Pipeline(stages) => format!("({})", each(stages, " | ", |s| shape(&s.item))),
        Ast::Chain(parts) => format!("({})", each(parts, " ? ", |s| shape(&s.item))),
        Ast::Block { params, body } if params.is_empty() => format!("{{{}}}", stmts(body)),
        Ast::Block { params, body } => format!(
            "{{|{}| {}}}",
            each(params, " ", |p| p.item.to_string()),
            stmts(body)
        ),
        Ast::List(elems) => format!(
            "[{}]",
            each(elems, ", ", |e| match e {
                Elem::Single(a) => shape(&a.item),
                Elem::Spread(a) => format!("...{}", shape(&a.item)),
            })
        ),
        Ast::Record { base, fields } => {
            let base = base.iter().map(|a| format!("...{}", shape(&a.item)));
            let fields = fields
                .iter()
                .map(|(key, value)| format!("{}: {}", key.item, shape(&value.item)));
            format!("[{}]", base.chain(fields).collect::<Vec<_>>().join(", "))
        }
        Ast::Map(entries) => format!(
            "[:{}]",
            each(entries, "", |e| match e {
                Keyed::Entry(key, value) => {
                    format!(", {}: {}", shape(&key.item), shape(&value.item))
                }
                Keyed::Spread(a) => format!(", ...{}", shape(&a.item)),
            })
        ),
        Ast::Interpolation(parts) => format!("(str {})", each(parts, " ", |p| shape(&p.item))),
        Ast::Tag { label, payload } => match payload {
            Some(p) => format!("(`{label} {})", shape(&p.item)),
            None => format!("`{label}"),
        },
        Ast::Case {
            scrutinee,
            arms,
            rest,
        } => format!(
            "(case {}{}{})",
            shape(&scrutinee.item),
            each(arms, "", |arm| format!(
                " `{}: {}",
                arm.tag.item,
                shape(&arm.body.item)
            )),
            rest.as_ref()
                .map_or_else(String::new, |rest| format!(" _: {}", shape(&rest.item)))
        ),
        Ast::Binary(l, op, r) => {
            format!("({} {} {})", shape(&l.item), op.symbol(), shape(&r.item))
        }
        Ast::And(l, r) => format!("({} && {})", shape(&l.item), shape(&r.item)),
        Ast::Or(l, r) => format!("({} || {})", shape(&l.item), shape(&r.item)),
        Ast::Negate(v) => format!("(neg {})", shape(&v.item)),
        Ast::Not(v) => format!("(not {})", shape(&v.item)),
        Ast::Index { target, keys } => format!(
            "(ix {}{})",
            shape(&target.item),
            each(keys, "", |key| match &key.item {
                IndexKey::Label(s) => format!(" .{s}"),
                IndexKey::Position(n) => format!(" {n}"),
                IndexKey::Data(v) => format!(" ={}", shape(v)),
            })
        ),
        Ast::Force(v) => format!("!{}", shape(&v.item)),
        Ast::If { branches, else_ } => {
            let branch =
                |b: &IfBranch<'_>| format!(" {} {}", shape(&b.cond.item), shape(&b.body.item));
            let else_ = else_.as_ref().map(|e| format!(" else {}", shape(&e.item)));
            format!(
                "(if{}{})",
                each(branches, "", branch),
                else_.unwrap_or_default()
            )
        }
    }
}

/// Assert that each source parses to the statements written beside it.
#[track_caller]
fn parses(cases: &[(&str, &str)]) {
    for (src, want) in cases {
        let ast = parse(src).unwrap_or_else(|e| panic!("{src:?} must parse, got: {}", e.message));
        assert_eq!(stmts(&ast), *want, "{src:?}");
    }
}

/// Assert that each source is refused in words holding the fragment beside it.
#[track_caller]
fn refuses(cases: &[(&str, &str)]) {
    for (src, says) in cases {
        let err = parse(src).expect_err(src);
        assert!(err.message.contains(says), "{src:?}: {}", err.message);
    }
}

fn text(src: &str, span: Option<Span>) -> &str {
    &src[span.expect("a located error").range()]
}

// ── Heads, stages and continuations ─────────────────────────────────

#[test]
fn a_head_is_a_name_a_path_or_a_value() {
    parses(&[
        ("$map $upper ['a']", "(<$map> $upper [\"a\"])"),
        ("$map", "$map"),
        ("42 foo", "(<42> foo)"),
        ("^git status", "(^git status)"),
        ("^git", "(^git)"),
        ("^try arg", "(^try arg)"),
        ("^use lib.ral", "(^use lib.ral)"),
        ("^x=5", "(^x=5)"),
        ("./script", "(^path:./script)"),
        ("^./script", "(^path:./script)"),
        ("~/bin/x a", "(^~/bin/x a)"),
        ("~/.local/bin/claude", "(^~/.local/bin/claude)"),
        ("echo ~bob \"\"", "(echo ~bob \"\")"),
        // `$[foo]` is the word as a value, never a command named `foo`.
        ("let x = $[foo]", "(let x foo)"),
        ("$[~]; let h = ~", "~; (let h ~)"),
    ]);
}

/// Any atom follows `^`; the head keeps what was typed, and its text's span
/// stops short of the `^`.
#[test]
fn what_follows_a_caret_is_any_atom() {
    for (src, typed) in [
        ("^git", "^git"),
        ("^true", "^true"),
        ("^7", "^7"),
        ("^./x", "^./x"),
        ("./x", "./x"),
        ("^~/x", "^~/x"),
        ("^'./a b'", "^'./a b'"),
        ("^\"$d/x\"", "^…"),
        ("^$tool", "^$tool"),
        ("^$t[0]", "^…"),
        ("^!{which x}", "^…"),
        ("^[a, b]", "^…"),
        ("^{ x }", "^…"),
        ("^()", "^…"),
        ("^$[7]", "^…"),
    ] {
        let ast = parse(src).expect(src);
        let Ast::Call { head, .. } = &ast[0].item else {
            panic!("{src:?}: a call")
        };
        let Head::Program {
            text: atom,
            written,
        } = &head.item
        else {
            panic!("{src:?}: a program head")
        };
        assert_eq!(*written, typed, "{src:?}");
        assert_eq!(text(src, atom.span), src.trim_start_matches('^'), "{src:?}");
    }
    refuses(&[("^...$x", "takes one word"), ("^ 'x'", "`^` attaches")]);
}

#[test]
fn pipes_and_chains_continue_across_newlines_but_not_past_a_semicolon() {
    parses(&[
        ("'abc' | blah", "(\"abc\" | (blah))"),
        ("echo hello |\nupper", "((echo hello) | (upper))"),
        ("echo hello\n| upper", "((echo hello) | (upper))"),
        ("a\n? b", "((a) ? (b))"),
        ("a ?\n\n  b", "((a) ? (b))"),
        ("a\n?\nb", "((a) ? (b))"),
        ("let x = a ? b", "(let x ((a) ? (b)))"),
        ("let x = a\n? b", "(let x ((a) ? (b)))"),
        ("let x =\necho hi", "(let x (echo hi))"),
    ]);
    refuses(&[
        ("a ; | b", "a pipeline needs a command before `|`"),
        ("a | ; b", "expected a command after `|`, found `;`"),
        ("a |\n; b", "expected a command after `|`, found `;`"),
        ("a ; ? b", "`?` needs a command before it"),
        ("a\n; ? b", "`?` needs a command before it"),
        ("a ? ; b", "expected a command after `?`, found `;`"),
    ]);
}

#[test]
fn a_form_ends_at_its_line() {
    parses(&[
        ("if true { a }\necho b", "(if true {(a)}); (echo b)"),
        (
            "case $r [`ok: { |v| a }]\necho b",
            "(case $r `ok: {|v| (a)}); (echo b)",
        ),
        (
            "case $r [`ok: { |v| a }] | cat",
            "((case $r `ok: {|v| (a)}) | (cat))",
        ),
        ("case\n$x\n[`a: $f]", "(case $x `a: $f)"),
        (
            "[a: { let x = hi\nreturn $x }]",
            "[a: {(let x (hi)); (return $x)}]",
        ),
        ("[\n    a: { b },\n    c: { d },\n]", "[a: {(b)}, c: {(d)}]"),
        ("{ if $c { a }\nelse { b } }", "{(if $c {(a)} else {(b)})}"),
    ]);
    refuses(&[
        ("if true { a } echo b", "after the `if` form"),
        ("case $r [`ok: { |v| a }] echo b", "after the `case` form"),
        ("else { b }", "continues an `if`"),
        ("elsif $c { b }", "continues an `if`"),
        ("echo hi\nelse { b }", "continues an `if`"),
        ("echo hi | elsif $c { b }", "continues an `if`"),
    ]);
}

/// The REPL asks for another line exactly when some suffix completes the
/// input, and never over a definite error that no suffix can repair.
#[test]
fn continuation_is_asked_only_where_a_suffix_completes_the_input() {
    for (prefix, suffix) in [
        ("let f = {", " return 1 }"),
        ("let f = {# comment", "\n }"),
        ("return [a, b", "]"),
        ("\"foo", "\""),
        ("\"foo !{cmd", "}\""),
        ("echo $(x", ")"),
        ("$[1 +", " 2]"),
        ("let x =", " 1"),
        ("echo hi |", " cat"),
        ("echo a ?", " b"),
        ("if $c", " { a }"),
        ("if true x\nelsif", " $c { y }"),
        ("case", " $x [`a: $f]"),
    ] {
        assert!(needs_continuation(prefix), "{prefix:?} must ask for more");
        assert!(
            parse(&format!("{prefix}{suffix}")).is_ok(),
            "{prefix:?}{suffix:?}"
        );
    }
    for src in [
        "{ ]",
        "[a }",
        "echo hi }",
        "echo \"\\z\"",
        "$[1 + ]",
        "^",
        "let x = ; y",
        "if $c;",
    ] {
        assert!(parse(src).is_err(), "{src:?} must not parse");
        assert!(!needs_continuation(src), "{src:?} is beyond repair");
    }
    // A trailing `=` outside a binder is a word.
    for src in [
        "let f = { return $[1] } # done",
        "echo done # done",
        "x =",
        "echo a =",
    ] {
        assert!(parse(src).is_ok(), "{src:?}");
        assert!(!needs_continuation(src), "{src:?} is complete");
    }
}

/// What stands where a keyword or operator demands more is named.
#[test]
fn a_missing_part_names_what_stands_there() {
    refuses(&[
        (
            "let x = ; y",
            "expected the right-hand side of the `let` binding, found `;`",
        ),
        ("a |; b", "expected a command after `|`, found `;`"),
        ("{ a ? }", "expected a command after `?`, found `}`"),
        ("if $c;", "expected the `if` body, found `;`"),
        (
            "if $c {a} elsif $d;",
            "expected the `elsif` body, found `;`",
        ),
        ("echo ]", "expected a value, found `]`"),
        ("$[(1 + 2]", "expected `)`, found end of input"),
        ("if $c {a} 'b'", "unexpected `'…'` after the `if` form"),
        ("$[1 2]", "expected an operator before `2`"),
        ("[...[a: 1", "unterminated `[…]`"),
    ]);
}

// ── Touching words ──────────────────────────────────────────────────

#[track_caller]
fn touching(src: &str) -> (Span, Span, Span) {
    match parse(src).expect_err(src) {
        ParseError {
            kind: ParseErrorKind::Touching { atoms, .. },
            ..
        } => (atoms[0], atoms[1], atoms[0].join(atoms[atoms.len() - 1])),
        err => panic!("{src:?} must be refused as touching, got: {}", err.message),
    }
}

#[test]
fn touching_atoms_in_command_position_are_refused() {
    for src in [
        "echo --prefix=$d",
        "echo --prefix='/opt/my dir'",
        "echo $p/x",
        "echo $n.txt",
        "echo 'a'\"b\"'c'",
        "echo $h[a]x",
        "echo'x'",
        "echo a > $dir/out",
        "echo a$[1+1]b",
        "echo $(h)[file]",
        "echo !$(h)[file]",
        "$m[$(r)[k]]",
        "[$(r)[k]: 1]",
        "cmd 2>&1x",
        "case $x [`a: $f]b",
        "echo `ok\"yes\"",
        "echo `ok[1, 2]",
        "echo `ok$y",
        "echo `ok{a}",
        "return $[`ok+1]",
    ] {
        touching(src);
    }
}

#[test]
fn touching_atoms_in_a_binding_are_refused() {
    for src in [
        "let[a] = [1]",
        "let x =[1]",
        "let x =$y",
        "let [a]= [1]",
        "let x'y' = 1",
        "f { |a[b]| $a }",
        "let [a'b'] = $x",
        "let [k: v'w'] = $r",
    ] {
        touching(src);
    }
}

/// Whatever begins where a unit ends is the second word, and the run is
/// everything that keeps touching.
#[test]
fn touching_is_refused_naming_both_words_and_the_run() {
    for (src, first, second, run) in [
        ("try{a}{b}", "try", "{a}", "try{a}{b}"),
        ("try{a} {b}", "try", "{a}", "try{a}"),
        ("if $c{a}", "$c", "{a}", "$c{a}"),
        ("return'x'", "return", "'x'", "return'x'"),
        ("[a'b']", "a", "'b'", "a'b'"),
        ("$[1'a']", "1", "'a'", "1'a'"),
        ("$[(1)'a']", "(1)", "'a'", "(1)'a'"),
        ("$[-5'a']", "-5", "'a'", "-5'a'"),
        ("$(red)[x]", "$(red)", "[x]", "$(red)[x]"),
        ("cmd >$x'a'", "$x", "'a'", "$x'a'"),
        ("{a}'b'", "{a}", "'b'", "{a}'b'"),
        ("$[not$x]", "not", "$x", "not$x"),
        ("^ls$x", "ls", "$x", "ls$x"),
        ("f !$x'a'", "!$x", "'a'", "!$x'a'"),
    ] {
        let (f, s, r) = touching(src);
        let text = |span: Span| &src[span.range()];
        assert_eq!((text(f), text(s), text(r)), (first, second, run), "{src:?}");
    }
}

#[test]
fn grammatical_adjacency_still_parses() {
    for src in [
        "echo ...$xs",
        "echo a >file",
        "echo a 2>x",
        "echo a|cat",
        "echo a;echo b",
        "echo a 'b' \"c\" $d",
        "a>f",
        "cmd a> f",
        "[1][2]",
        "`ok 5",
        "echo [http://x, y]",
    ] {
        if let Err(err) = parse(src) {
            panic!("{src:?} must parse, got: {}", err.message);
        }
    }
}

/// `^`, `...` and `!` mark what follows them, so each must touch it.
#[test]
fn an_attachment_must_touch_what_it_marks() {
    refuses(&[
        ("^ ls", "`^` attaches"),
        ("echo ... $x", "`...`"),
        ("echo [... $x]", "`...`"),
        ("let [a, ... r] = $x", "`...`"),
        ("echo ! $x", "`!` forces"),
    ]);
}

// ── Expressions ─────────────────────────────────────────────────────

#[test]
fn expressions_group_by_precedence_over_any_atom() {
    parses(&[
        ("$[2 + 3 * 4]", "(2 + (3 * 4))"),
        ("$[5 - 2 - 1]", "((5 - 2) - 1)"),
        ("$[not $x == 0]", "((not $x) == 0)"),
        ("$[$s == 'quit']", "($s == \"quit\")"),
        ("$[!{f}[k] + [1][0]]", "((ix !{(f)} .k) + (ix [1] 0))"),
        // `2>` is no descriptor here, however it is spaced.
        ("$[2>3]", "(2 > 3)"),
        ("$[$x<3]", "($x < 3)"),
        ("$[`a == `b]", "(`a == `b)"),
        // Outside `$[…]`, `>=` redirects to a file.
        ("echo a >= b", "(echo a write> = b)"),
    ]);
}

/// Where a value is due, a `+` or `-` touching a numeral is its sign,
/// `i64::MIN` included; after a value it is binary, however it is spaced.
#[test]
fn a_sign_is_the_numerals_where_a_value_is_due() {
    parses(&[
        ("$[-9223372036854775808]", "-9223372036854775808"),
        ("$[+5]", "5"),
        ("$[-.5]", "-0.5"),
        ("$[-1.5e+3]", "-1500.0"),
        ("$[(-1)]", "-1"),
        ("$[2*-3]", "(2 * -3)"),
        ("$[--5]", "(neg -5)"),
        ("$[-+5]", "(neg 5)"),
        ("$[- 5]", "(neg 5)"),
        ("$[`a -1]", "(`a -1)"),
        ("$[5 -1]", "(5 - 1)"),
        ("$[5-1]", "(5 - 1)"),
        ("$[$x -1]", "($x - 1)"),
        ("$[(1)-5]", "(1 - 5)"),
        ("$['a' -1]", "(\"a\" - 1)"),
        ("$[`a - 1]", "(`a - 1)"),
    ]);
    refuses(&[
        (
            "$[-9223372036854775809]",
            "`-9223372036854775809` is too large for an Int",
        ),
        ("$[[a, 1.0e999]]", "`1.0e999` is too large for a Float"),
        (
            "$[+ 5]",
            "`+` is an operator and needs an operand on each side",
        ),
        ("$[+$x]", "`+` is an operator"),
        ("$[+-5]", "`+` is an operator"),
        ("$[< 3]", "`<` is an operator"),
        ("$[-1e6]", "a float needs a point: write `1.0e6`"),
        ("$[-5abc]", "`5abc` is the string '5abc' here"),
    ]);
}

/// A word shaped like a number is one in `$[…]`, down to the next `{`, and text
/// everywhere else.
#[test]
fn a_numeral_is_a_number_in_an_expression_alone() {
    for (src, number) in [
        ("echo 5", false),
        ("let n = 5", false),
        ("5", false),
        ("[5, a]", false),
        ("a > 5", false),
        ("$[5]", true),
        ("$[(5)]", true),
        ("$[[a: [`t 5]]]", true),
        ("$[$r['5']]", false),
        ("$[!{echo 5}]", false),
        ("$[[{ 5 }]]", false),
        ("$[!{echo $[5]}]", true),
        ("$[[{ a }, 5]]", true),
        ("\"$[5]\"", true),
        ("\"$[!{echo 5}]\"", false),
    ] {
        let ast = format!("{:?}", parse(src).expect(src));
        assert_eq!(ast.contains("Int(5)"), number, "{src}: {ast}");
    }
}

// ── Strings, splices, force and keys ────────────────────────────────

#[test]
fn text_borrows_the_source_unless_decoded() {
    let source = "\"é$x\\t\"";
    let ast = parse(source).unwrap();
    let Ast::Interpolation(parts) = &ast[0].item else {
        panic!("expected an interpolation");
    };
    let [prefix, _, suffix] = parts.as_slice() else {
        panic!("unexpected parts: {parts:?}");
    };
    assert!(
        matches!(&prefix.item, Ast::Literal(Cow::Borrowed(s)) if s.as_ptr() == source[1..3].as_ptr())
    );
    assert!(matches!(&suffix.item, Ast::Literal(Cow::Owned(s)) if s == "\t"));
    assert_eq!(text(source, suffix.span), "\\t");
}

/// `!` reaches over a dereference's keys but not over a block's. A string's
/// splice reads as it does outside, a `!` before `$` is text there, and
/// `$(name)` takes no key at all.
#[test]
fn force_reaches_over_a_dereference_but_not_a_block() {
    for (src, want) in [
        ("$h[k]", "(ix $h .k)"),
        ("!{f}[k]", "(ix !{(f)} .k)"),
        ("$[$h][k]", "(ix $h .k)"),
        ("$m[$r[k]]", "(ix $m =(ix $r .k))"),
        ("$m[$xs[0]]", "(ix $m =(ix $xs 0))"),
        ("$m[!{f}[k]]", "(ix $m =(ix !{(f)} .k))"),
        ("$m[!$f[k]]", "(ix $m =!(ix $f .k))"),
    ] {
        parses(&[
            (&format!("echo {src}"), &format!("(echo {want})")),
            (
                &format!("\"<{src}>\""),
                &format!("(str \"<\" {want} \">\")"),
            ),
        ]);
    }
    parses(&[
        ("echo !$p[k] !$d", "(echo !(ix $p .k) !$d)"),
        ("\"<!$p[k]\"", "(str \"<!\" (ix $p .k))"),
        ("\"$(h)[file]\"", "(str $h \"[file]\")"),
    ]);
}

#[test]
fn an_index_key_is_a_name_a_position_or_a_value() {
    refuses(&[
        ("$m[{a}]", "expected a value, found"),
        ("$m[[a]]", "expected a value, found"),
        ("$m[()]", "expected a value, found"),
        ("$m[`a]", "names a variant"),
        ("$m[a/b]", "a path is not an index key"),
        ("$m[~/b]", "a `~` or `xdg:` path is not an index key"),
        ("$m[-1]", "is not a list position"),
        ("$m[1.5]", "is not a list position"),
    ]);
}

// ── Collections ─────────────────────────────────────────────────────

/// A key anywhere makes a record, a computed key or a leading `:` a map.
#[test]
fn a_bracket_is_a_list_a_record_or_a_map_by_its_keys() {
    parses(&[
        ("[]", "[]"),
        ("[:]", "[:]"),
        ("[...$xs, a]", "[...$xs, a]"),
        ("[...$d, k: 'v']", "[...$d, k: \"v\"]"),
        ("[...[a: 1], b: 2]", "[...[a: 1], b: 2]"),
        ("[\"a\": 1, 'b': true]", "[a: 1, b: true]"),
        (
            "[:, a: 1, \"k\": 'v', ...$d]",
            "[:, \"a\": 1, \"k\": \"v\", ...$d]",
        ),
        ("[\"$a-x\": 1]", "[:, (str $a-x): 1]"),
        ("[a: 1, $k: 2]", "[:, \"a\": 1, $k: 2]"),
        ("[$k: 1, a: 2]", "[:, $k: 1, \"a\": 2]"),
        ("[:, $k: 1, a: 2]", "[:, $k: 1, \"a\": 2]"),
    ]);
    for (key, want) in [
        ("$['k']", "\"k\""),
        ("!{f}", "!{(f)}"),
        ("!$f", "!$f"),
        ("$r[k]", "(ix $r .k)"),
        ("!{f}[k]", "(ix !{(f)} .k)"),
        ("!$f[k]", "!(ix $f .k)"),
    ] {
        parses(&[
            (&format!("[{key}: 1]"), &format!("[:, {want}: 1]")),
            (
                &format!("[a: 1, {key}: 2]"),
                &format!("[:, \"a\": 1, {want}: 2]"),
            ),
            (&format!("[{key}]"), &format!("[{want}]")),
        ]);
    }
}

#[test]
fn a_key_is_written_as_a_name_text_or_a_value() {
    refuses(&[
        ("[{a}: 1]", "expected `,` or `]` after the entry"),
        ("[[a]: 1]", "expected `,` or `]` after the entry"),
        ("[(): 1]", "expected `,` or `]` after the entry"),
        ("[a[0]: 1]", "expected `,` or `]` after the entry"),
        ("[\"a\"[0]: 1]", "expected `,` or `]` after the entry"),
        (
            "[123: 1]",
            "is shaped like a number, and a key is a name or a string",
        ),
        ("[@: 1]", "expected a key"),
        ("[$r[k]: ]", "this key has no value after its `:`"),
        ("[$r [k]: 1]", "an entry is one value"),
        ("[:, \"k\": 1, 5]", "this entry has no key"),
        ("[k: 'v', ...$d]", "a record's spread comes first"),
        // A tag names a variant, so it keys nothing.
        ("[`dev: 8080]", "names a variant"),
        ("[:, x: 1, `dev: 8080]", "names a variant"),
        ("[$k: 1, `dev: 2]", "names a variant"),
        ("let [`dev: p] = $x", "names a variant"),
        // A pattern's key is written out.
        ("let [$['k']: x] = $m", "expected a pattern"),
        ("let [!{f}: x] = $m", "expected a pattern"),
        ("let [$r[k]: x] = $m", "expected a pattern"),
    ]);
}

#[test]
fn a_value_that_runs_on_says_how() {
    use Reading::{Binding, Command, Expression, Statement, Value};
    for (src, want) in [
        ("[k: map { |x| $x } $y]", Command),
        ("[str $x]", Command),
        ("[k: $f 1]", Command),
        ("[k: if $c { 1 } else { 2 }]", Statement("if".into())),
        ("[k: let x = 1]", Binding),
        ("[1 2]", Value),
        ("within [dir: pwd -P] { ls }", Command),
        ("[a | b]", Command),
        ("[k: $x | f]", Command),
        ("[a ? b]", Command),
        ("[a > f]", Command),
        ("[1 | 2]", Value),
        ("$[[n: $n + 1]]", Expression),
        ("[n: !{f} > 1]", Expression),
        ("[n: 1 + $n]", Expression),
        ("[n: expr + 1]", Command),
        ("if exists /tmp { a }", Command),
        ("if not true { a }", Expression),
        ("if true { a } elsif exists x { b }", Command),
        ("if $x == 1 { a }", Expression),
        ("if $x > 0 { a }", Expression),
        ("if $x != 1 { a }", Expression),
        ("if $n == !{f} { a }", Expression),
        ("if $c then { a }", Value),
    ] {
        let err = parse(src).expect_err(src);
        let ParseErrorKind::RunsOn { reading, .. } = err.kind else {
            panic!("{src:?}: {err}");
        };
        assert_eq!(reading, want, "{src:?}");
    }
    parses(&[
        ("[if, else]", "[if, else]"),
        ("[k: !{str $x}]", "[k: !{(str $x)}]"),
    ]);
    for src in [
        "if $c $f else $g",
        "if $c !{f}",
        "if $c\n{ a }; b",
        "if $c { a } | b",
    ] {
        parse(src).expect(src);
    }
}

// ── Patterns and binders ────────────────────────────────────────────

#[test]
fn a_pattern_binds_each_name_once_and_its_rest_last() {
    parses(&[
        ("let [a, ...r,] = $x", "(let [a, ...r] $x)"),
        ("echo { |x x| $x }", "(echo {|x x| $x})"),
    ]);
    refuses(&[
        ("let [x, x] = [1, 2]", "binds `x` more than once"),
        ("let [x, [_, x]] = [1, [2, 3]]", "binds `x` more than once"),
        ("let [x, ...x] = [1, 2]", "binds `x` more than once"),
        ("let [a: x, b: x] = $m", "binds `x` more than once"),
        ("echo { |[x, x]| $x }", "binds `x` more than once"),
        ("let [a, ...r, b] = $x", "it comes last"),
        ("let [a, ...r b] = $x", "it comes last"),
    ]);
}

/// No keyword or value literal binds, whether a plain binder, a list
/// element, a rest name or a lambda parameter.
#[test]
fn a_reserved_word_is_no_binding_name() {
    use crate::syntax::{CONTROL_OPERATORS, FLOW_KEYWORDS, reserved_keyword_message};
    for word in CONTROL_OPERATORS
        .into_iter()
        .chain(FLOW_KEYWORDS)
        .chain(["true", "false"])
    {
        for src in [
            format!("let {word} = 1"),
            format!("let [a, {word}] = $x"),
            format!("let [...{word}] = $x"),
            format!("echo {{ |{word}| 1 }}"),
        ] {
            let err = parse(&src).expect_err(&src);
            assert_eq!(err.message, reserved_keyword_message(word), "{src}");
        }
    }
}

// ── Case ────────────────────────────────────────────────────────────

#[test]
fn a_case_arm_is_a_tag_and_a_one_parameter_body() {
    parses(&[
        (
            "case $r [`ok: { |[head: h]| $h }, `err: $handler, `no: !{ f }]",
            "(case $r `ok: {|[head: h]| $h} `err: $handler `no: !{(f)})",
        ),
        (
            "case $r [`ok: $f, _: { |o| a },]",
            "(case $r `ok: $f _: {|o| (a)})",
        ),
        ("case $r [`ok: $f, _: $g]", "(case $r `ok: $f _: $g)"),
        ("$[`a]", "`a"),
    ]);
    refuses(&[
        (
            "case $r [`ok: $f, _: { a }]",
            "the whole variant, but this one has none",
        ),
        (
            "case $r [`ok: $f, _: { |a b| c }]",
            "the whole variant, but this one has 2",
        ),
        ("case $r $handlers", "`case` wants its arms here"),
        (
            "case $r [`ok: { |v| a }, `ok: { |v| b }]",
            "already has a `ok arm",
        ),
        (
            "case $r [`ok: { a }]",
            "the tag's payload, but the `ok arm has none",
        ),
        (
            "case $r [`ok: { |a b| c }]",
            "the tag's payload, but the `ok arm has 2",
        ),
    ]);
}

// ── Redirects ───────────────────────────────────────────────────────

/// Each stream binds once, on any stage, and stands where it is written;
/// stderr always streams.
#[test]
fn redirects_bind_each_stream_once() {
    parses(&[
        ("cmd < i > o 2> e", "(cmd < i write> o stream 2> e)"),
        ("cmd 2> e > o < i", "(cmd stream 2> e write> o < i)"),
        ("cmd 2>&1 > o", "(cmd 2>&1 write> o)"),
        ("cat << $body", "(cat << $body)"),
        ("cmd > $c[log]", "(cmd write> (ix $c .log))"),
        ("cmd a > o b ...$c", "(cmd a write> o b ...$c)"),
        ("$f > o a", "(<$f> write> o a)"),
        ("$f > out", "[$f write> out]"),
        ("return 1 > f", "[(return 1) write> f]"),
        (
            "try { a } { b } > out 2>&1",
            "[(try {(a)} {(b)}) write> out 2>&1]",
        ),
        (
            "if $c {a} else {b} > f",
            "[(if $c {(a)} else {(b)}) write> f]",
        ),
        (
            "case $x [`a: { |v| b }] 2> e",
            "[(case $x `a: {|v| (b)}) stream 2> e]",
        ),
    ]);
    let src = "cmd > a >> b";
    assert_eq!(text(src, parse(src).expect_err(src).span), ">> b");
    refuses(&[
        ("cmd < a << #'b'#", "fed twice"),
        ("cmd > a >> b", "redirected twice"),
        ("cmd 2> a 2> b", "redirected twice"),
        ("cmd 2> e 2>&1", "redirected twice"),
        ("cmd 2>&1 2> e", "redirected twice"),
        ("cmd 2>&1 2>&1", "written twice"),
        ("try { a } { b } > a > b", "redirected twice"),
        ("cat << EOF", "no heredocs"),
        ("echo hi\n> out", "redirect must follow a command"),
        ("cmd > > f", "`>` needs a file to write to"),
    ]);
}

// ── Control operators ───────────────────────────────────────────────

#[test]
fn a_control_operator_reads_its_operands() {
    parses(&[
        (
            "guard { a } { |r| b } { |r end| c }",
            "(guard {(a)} {|r| (b)} {|r end| (c)})",
        ),
        (
            "grant [allow: [run: []]] { b }",
            "(grant [allow: [run: []]] {(b)})",
        ),
        ("exits [1] { b } { |n| c }", "(exits [1] {(b)} {|n| (c)})"),
        ("audit { b }", "(audit {(b)})"),
        ("gather { b }", "(gather {(b)})"),
        ("spawn { b }", "(spawn _ {(b)})"),
        (
            "spawn 'sort the log' { b } > out",
            "[(spawn \"sort the log\" {(b)}) write> out]",
        ),
        ("within [] { b }", "(within [] {(b)})"),
        (
            "within [handlers: [:, a: { |x| b }], dir: '/'] { c }",
            "(within [handlers: [:, \"a\": {|x| (b)}], dir: \"/\"] {(c)})",
        ),
    ]);
    refuses(&[
        ("guard", "guard requires 3 arguments"),
        ("guard { a }", "guard requires 3 arguments"),
        ("guard { a } { |r| b }", "guard requires 3 arguments"),
        ("use", "use requires 1 argument (a written path); got 0"),
        ("use a b", "use requires 1 argument (a written path); got 2"),
        ("use ...$paths", "`use` takes its operands by position"),
    ]);
}

/// The options are named in writing, each once, in the form's own bracket.
#[test]
fn a_scopes_options_are_written_in_its_bracket() {
    refuses(&[
        ("within [:] { b }", "a map, whose keys are data"),
        ("within [$k: 1] { b }", "options are named in writing"),
        (
            "within [$['dir']: '/'] { b }",
            "options are named in writing",
        ),
        (
            "within $o { b }",
            "takes its options written in its own bracket",
        ),
        (
            "grant $o { b }",
            "takes its options written in its own bracket",
        ),
        (
            "within (mk) { b }",
            "takes its options written in its own bracket",
        ),
        (
            "within [dir: 'x', ...$rest] { b }",
            "takes its options written in its own bracket",
        ),
        (
            "grant [...$rest] { b }",
            "takes its options written in its own bracket",
        ),
        (
            "within [dir: 'a', dir: 'b'] { b }",
            "`dir` is written twice",
        ),
        (
            "grant [net: true, net: false] { b }",
            "`net` is written twice",
        ),
    ]);
}

#[test]
fn use_keeps_its_operand_span_and_takes_no_expression() {
    for written in ["lib.ral", "'lib.ral'", "\"lib.ral\"", "~/lib.ral", "$path"] {
        let src = format!("use {written}");
        let [stmt] = &parse(&src).expect("parse")[..] else {
            panic!("expected one statement");
        };
        let Ast::Scope(ScopeAst::Use { path }) = &stmt.item else {
            panic!("expected use: {stmt:?}");
        };
        assert_eq!(text(&src, path.span), written);
    }
    for written in ["$['lib.ral']", "$[1]", "$[1 + 1]"] {
        let src = format!("use {written}");
        let error = parse(&src).expect_err(&src);
        assert_eq!(error.message, crate::syntax::USE_WRITTEN_PATH);
        assert_eq!(text(&src, error.span), written);
    }
}

// ── The nesting cap ─────────────────────────────────────────────────

/// What refuses a shape past the cap: the lexer's delimiter stack, or the
/// parser's descent.
enum Guard {
    Lexer,
    Parser,
}

/// A shape's name, its guard, and its source at a given depth.
type NestingShape = (&'static str, Guard, fn(usize) -> String);

/// Each shape the cap bounds, written as source `d` levels deep.  A leaf
/// operand is a level of its own, so a shape ending in one nests that much
/// less to reach the same depth.
const NESTING_SHAPES: [NestingShape; 14] = [
    ("blocks", Guard::Parser, |d| {
        format!("{}{}", "{".repeat(d), "}".repeat(d))
    }),
    ("lists", Guard::Parser, |d| {
        format!("return {}{}", "[".repeat(d), "]".repeat(d))
    }),
    ("index keys", Guard::Parser, |d| {
        format!("return {}0{}", "$x[".repeat(d), "]".repeat(d))
    }),
    ("tags", Guard::Parser, |d| {
        format!("return {}", "`a ".repeat(d))
    }),
    ("list patterns", Guard::Parser, |d| {
        format!("let {}a{} = x", "[".repeat(d - 1), "]".repeat(d - 1))
    }),
    ("grouped operands", Guard::Parser, |d| {
        format!("return $[{}1{}]", "(".repeat(d - 3), ")".repeat(d - 3))
    }),
    ("negations", Guard::Parser, |d| {
        format!("return $[{}1]", "- ".repeat(d - 3))
    }),
    ("`not`s", Guard::Parser, |d| {
        format!("return $[{}true]", "not ".repeat(d - 3))
    }),
    ("case arms", Guard::Parser, |d| {
        format!(
            "{}1{}",
            "case $x [`a: {|p| ".repeat(d - 1),
            "}]".repeat(d - 1)
        )
    }),
    ("tags across an expression block", Guard::Parser, |d| {
        format!("return {}$[{}1]", "`a ".repeat(30), "`b ".repeat(d - 33))
    }),
    ("tags across a splice", Guard::Parser, |d| {
        let (outer, inner) = ("`a ".repeat(30), "`b ".repeat(d - 34));
        format!("return {outer}\"!{{return {inner}1}}\"")
    }),
    ("expression blocks", Guard::Lexer, |d| {
        format!("return {}1{}", "$[".repeat(d), "]".repeat(d))
    }),
    ("forced strings", Guard::Lexer, |d| {
        format!("return {}x{}", "\"!{echo ".repeat(d), "}\"".repeat(d))
    }),
    ("expressions in strings", Guard::Lexer, |d| {
        format!("return {}1{}", "\"$[".repeat(d), "]\"".repeat(d))
    }),
];

/// At `NESTING_DEPTH_LIMIT` the owning guard admits the shape, and one more is
/// refused with the shared diagnostic: the lexer's refusal is a lex error, the
/// parser's a plain one over a token stream the lexer accepted.
#[test]
fn the_nesting_cap_admits_its_limit_and_refuses_one_more() {
    // The limit is sized for the front end's own stack, not a test thread's.
    crate::compile::on_compile_stack(|| {
        for (shape, guard, source) in NESTING_SHAPES {
            let at_limit = source(NESTING_DEPTH_LIMIT);
            let admitted = match guard {
                Guard::Lexer => lexer::lex(&at_limit).is_ok(),
                Guard::Parser => parse(&at_limit).is_ok(),
            };
            assert!(admitted, "{shape}: the limit itself is admitted");
            let past = source(NESTING_DEPTH_LIMIT + 1);
            let err = parse(&past).expect_err(shape);
            assert_eq!(err.message, nesting_too_deep_message(), "{shape}");
            match (guard, &err.kind) {
                (Guard::Lexer, ParseErrorKind::Lex(LexErrorKind::Other(_))) => {}
                (Guard::Parser, ParseErrorKind::Plain { .. }) => {
                    assert!(lexer::lex(&past).is_ok(), "{shape}: the lexer admits it");
                }
                (_, kind) => panic!("{shape}: refused by the wrong guard: {kind:?}"),
            }
        }
    })
    .unwrap();
}

/// The heredoc refusal reads the word written, not what it elaborates to.
#[test]
fn a_here_string_takes_any_value_but_a_bare_word() {
    for src in [
        "cat << $[42]",
        "cat << $[1 + 1]",
        "cat << $n",
        "cat << '42'",
    ] {
        if let Err(err) = parse(src) {
            panic!("{src:?} must parse, got: {}", err.message);
        }
    }
    for src in ["cat << 42", "cat << EOF", "cat << true"] {
        let err = parse(src).expect_err(src);
        assert_eq!(err.message, crate::syntax::NO_HEREDOCS, "{src:?}");
    }
}

// ── Targeted diagnostics ────────────────────────────────────────────

/// The reflexes of other shells are refused with ral's spelling, a glued
/// colon among them.
#[test]
fn a_reflex_is_refused_with_its_ral_spelling() {
    for (src, said, help) in [
        (
            "if $c {a} else if $d {b}",
            "`else if` is spelled `elsif`",
            "elsif $cond",
        ),
        ("x=5", "the shell's assignment", "`let x = 5`"),
        ("FOO=bar ls", "a program named `FOO=bar`", "[:, FOO: bar]"),
        ("echo hi!", "`!` forces", "'hello!'"),
        ("let [a:x] = $r", "the colon after `a`", "`[a: x]`"),
        (
            "case $x [`a:{ |v| $v }]",
            "the colon after `` `a ``",
            "[`a: { |v| … }]",
        ),
        (
            "echo [host:\"h\"]",
            "the colon after `host` touches",
            "after the colon: `host: value`",
        ),
        (
            "echo [a: 1, port:$p]",
            "the colon after `port`",
            "`port: value`",
        ),
        (
            "within [dir:$d] { a }",
            "the colon after `dir`",
            "`dir: value`",
        ),
    ] {
        let err = parse(src).expect_err(src);
        assert!(err.message.contains(said), "{src:?}: {}", err.message);
        let ParseErrorKind::Plain {
            hint: Some(hint), ..
        } = &err.kind
        else {
            panic!("{src:?} must offer help, got: {err:?}");
        };
        assert!(hint.contains(help), "{src:?}: {hint}");
    }
    refuses(&[
        (
            "$[$a -lt 5]",
            "`-lt` is test(1)'s comparison: `$[…]` writes it `<`",
        ),
        ("$[$a -ge 5]", "writes it `>=`"),
        ("$[$a - lt 5]", "`-lt` is test(1)'s comparison"),
        ("$[-lt]", "did you mean `$lt`?"),
        ("$[$a and $b]", "`$[…]` writes it `&&`"),
        ("$[($a or $b) && $c]", "`$[…]` writes it `||`"),
        ("a ? b &", "spawn"),
        ("cat log | grep error &", "spawn"),
        ("let x = cargo build &", "spawn"),
        ("{ sleep 10 & }", "spawn"),
    ]);
}

#[test]
fn no_entry_touches_the_comma_before_it() {
    for src in [
        "[a,b]",
        "[$a,$b]",
        "['a','b']",
        "[[a],[b]]",
        "[a,...$xs]",
        "[a: 1,b: 2]",
        "[a, b,c]",
        "[:,a: 1]",
        "let [x,y] = $p",
        "let [a: x,b: y] = $p",
        "f { |[x,y]| g }",
        "case $x [`a: $f,`b: $g]",
        "within [dir: a,env: $e] { f }",
        "\"!{f [a,b]}\"",
    ] {
        let err = parse(src).expect_err(src);
        assert!(
            err.message.contains("touches the"),
            "{src:?}: {}",
            err.message
        );
        assert_eq!(text(src, err.span), ",", "{src:?}");
    }
    for src in [
        "[a, b]",
        "[a,\n b]",
        "[a,\tb]",
        "[a,\r\nb]",
        "[a,]",
        "[a ,\n]",
        "[a,# c\n b]",
        "[:, a: 1]",
        "['a,b']",
        "[{ echo a,b }]",
        "echo a,b",
        "let [x, ...ys,] = $p",
    ] {
        parse(src).unwrap_or_else(|e| panic!("{src:?}: {e}"));
    }
    for (src, says) in [
        ("[a,,b]", "follows no entry"),
        ("$[1,2]", "one expression"),
        ("$m[a,b]", "expected `]`"),
    ] {
        let err = parse(src).expect_err(src);
        assert!(err.message.contains(says), "{src:?}: {}", err.message);
    }
    assert!(needs_continuation("return [a,"));
    assert!(needs_continuation("return [a,b"));
}
