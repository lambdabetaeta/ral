//! Binding modes: where a `let` captures a command, and where a command meets
//! a value and must be captured by hand.

use super::{blamed, captures, checked, codes_of, define, raw_errors, refused, scheme};
use ral_core::test_access::{has_weak_residuals, quantified, weak_residuals};
use ral_core::ty::Var;

/// A `let` captures each command that produces its value, once, whole and at
/// any depth, and nothing else is captured.
#[test]
fn only_a_let_of_a_command_captures() {
    for (src, count) in [
        ("let x = echo hi", 1),
        ("let f = { let x = echo hi; $x }", 1),
        ("let f = { echo hi }; let x = f", 1),
        ("let t = { echo hi }; let x = !$t", 1),
        ("let g = { |n| echo $n }; let x = g $[5]", 1),
        ("let x = echo hi | cat", 1),
        ("let x = if true { echo a } else { warn b }", 1),
        ("let x = try { echo a } { |e| echo b }", 1),
        (
            "let t = { echo a }; let u = { echo b }; let x = if true $t else $u",
            1,
        ),
        (
            "within [handlers: [:, curl: { |a| return () }]] { let x = curl foo }",
            1,
        ),
        (
            "within [handlers: [:, curl: { |_| let x = echo hi; echo $x }]] { curl }",
            1,
        ),
        ("let xs = map { |f| return !{echo $f} } $[[1, 2]]", 1),
        ("map { |f| let y = f $[1]; return $y } [{ |n| echo $n }]", 1),
        (
            "let g = { |f| if true { !$f } else { echo a }; let y = !$f; return $y }",
            1,
        ),
        ("echo hi", 0),
        ("let f = { echo hi; echo there }", 0),
        ("let x = to-json $[1] > f", 0),
        ("let f = { |t| !$t > out }; let x = f { echo hi }", 0),
        ("let xs = par { |x| echo $x; return () } $[[1, 2]] $[2]", 0),
        ("try { curl url > out } { |e| echo failed }", 0),
        ("each { |b| !$b } [{ echo hi }, { return () }]", 0),
        (
            "let g = { |f| !{!$f} $[1]; if true { !$f } else { return { |n| echo $n } } }",
            0,
        ),
    ] {
        assert_eq!(captures(&checked(src)), count, "{src}");
    }
}

/// A free unit producer is a command beside a command, in every join.
#[test]
fn a_unit_producer_joins_a_command() {
    for src in [
        "let f = { try { each-line { |l| warn $l } } { |e| echo failed } }",
        "let f = { let u = (); if true { return $u } else { echo a } }",
        "let f = { let u = (); if true { echo a } else { return $u } }",
        "let f = { case `a () [`a: { |p| return $p }, `b: { |_| echo bye }] }",
        "let f = { case `a { echo hi } [`b: { |_| echo bye }, `a: { |p| !$p }] }",
    ] {
        let top = checked(src);
        assert_eq!(
            (scheme(&top, "f").as_str(), captures(&top)),
            ("Command", 0),
            "{src}"
        );
    }
}

/// A join of a command and a value blames its later part and says how
/// to have the output; a capture written there repairs it.
#[test]
fn a_command_and_a_value_join_only_by_an_explicit_capture() {
    const TEXT: &str = "'s output is not captured: return it, `return !{…}`";
    const DECODED: &str = "decode it, `return !{… | from-json}`";
    for (src, hint, later, x) in [
        (
            "let x = if true { hostname } else { return 'b' }",
            TEXT,
            "'b'",
            "String",
        ),
        (
            "let x = if true { return 'b' } else { hostname }",
            TEXT,
            "hostname",
            "String",
        ),
        (
            "let t = { hostname }; let x = if true $t else { return b }",
            TEXT,
            "b",
            "",
        ),
        (
            "let x = try { hostname } { |e| return none }",
            TEXT,
            "none",
            "String",
        ),
        (
            "let x = try { return none } { |e| hostname }",
            TEXT,
            "hostname",
            "String",
        ),
        (
            "let x = case `a hi [`a: { |p| return $p }, `b: { |_| hostname }]",
            TEXT,
            "hostname",
            "String",
        ),
        (
            "let x = case `a hi [`b: { |_| hostname }, `a: { |p| return $p }]",
            TEXT,
            "$p",
            "String",
        ),
        (
            "let x = if true { hostname } else { from-json < f }",
            TEXT,
            "from-json < f",
            "String",
        ),
        // An integer is offered a decoder.
        (
            "let x = if true { hostname } else { return $[1] }",
            DECODED,
            "$[1]",
            "",
        ),
        (
            "let x = if true { return $[1] } else { hostname }",
            DECODED,
            "hostname",
            "",
        ),
        (
            "let x = { |n| if true { return $[$n - 1] } else { hostname } }",
            DECODED,
            "hostname",
            "",
        ),
    ] {
        let err = refused(src, "T0011");
        assert!(
            err.hint().is_some_and(|h| h.contains(hint)),
            "{src}: {err:?}"
        );
        assert_eq!(blamed(src, &err), later, "{src}");
        if !x.is_empty() {
            let repaired = checked(&src.replace("hostname", "return !{hostname}"));
            assert_eq!(
                (scheme(&repaired, "x").as_str(), captures(&repaired)),
                (x, 1),
                "{src}"
            );
        }
    }
}

/// `n - n` leaves its number free, and still a number is never a command.
#[test]
fn number_kind_joins_keep_the_value_grade_in_both_orders() {
    for (first, later) in [
        ("return $[$n - $n]", "echo done"),
        ("echo done", "return $[$n - $n]"),
    ] {
        let src = format!("let f = {{ |n| let r = if true {{ {first} }} else {{ {later} }}; $r }}");
        let err = refused(&src, "T0011");
        assert!(later.ends_with(blamed(&src, &err)), "{src}: {err:?}");
        assert_eq!(
            err.message(),
            "an `if` returns one type, but one branch is a command and the other returns a number"
        );
        checked(&src.replace("echo done", "return $[0]"));
    }
}

/// A handle pairs its grade with its payload, as a producer does.
#[test]
fn numeric_spawn_handle_lists_keep_grade_type_pairing_in_both_orders() {
    for (number, value) in [("1", "Handle (Returns Int)"), ("$n", "Handle (Returns α)")] {
        for handles in ["[$value, $command]", "[$command, $value]"] {
            let src = format!(
                "let f = {{ |n| let value = spawn {{ return $[$n - {number}] }}; \
                 let command = spawn {{ echo done }}; return {handles} }}"
            );
            let err = refused(&src, "T0010");
            let message = err.message();
            assert!(
                message.contains("Handle Command") && message.contains(value),
                "{message}"
            );
            assert!(err.hint().unwrap().contains("a list holds one type"));
            checked(&src.replace("echo done", "return $[0]"));
        }
    }
}

/// A callback that must return a value is told what to write, `return ()`
/// only where unit will do.
#[test]
fn a_command_callback_is_refused_where_a_value_is_wanted() {
    const VALUE: &str = "return its output, `{ |…| return !{…} }`";
    const UNIT: &str = "end it with `return ()`";
    for (src, hint, unit_ok, count) in [
        (
            "let g = { |n| echo $n }; let xs = map $g $[[1, 2]]",
            VALUE,
            true,
            1,
        ),
        (
            "let xs = par { |x| echo $x } $[[1, 2]] $[2]",
            VALUE,
            true,
            1,
        ),
        ("both { echo a } { echo b }", VALUE, true, 2),
        (
            "let g = { |f| let y = !$f; return $y }; g { echo hi }",
            VALUE,
            true,
            1,
        ),
        ("group-by { |x| echo $x } $[[1, 2]]", VALUE, false, 1),
        (
            "sort-list-by { |x| echo $x } $[[1, 2]]",
            "`return` a number",
            false,
            1,
        ),
        (
            "let p = { |x| echo $x }; filter $p $[[1, 2]]",
            "`passes { … }`",
            false,
            1,
        ),
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), vec!["T0011"; count], "{src}: {errs:?}");
        for err in errs {
            let got = err.hint().unwrap_or_default();
            assert!(got.contains(hint), "{src}: {got}");
            assert_eq!(got.contains(UNIT), unit_ok, "{src}: {got}");
        }
    }
}

/// Checking is one pass, so what a `let` binds is settled by what precedes it.
#[test]
fn a_let_commits_what_it_ran_to_return() {
    for (src, bind) in [
        (
            "let g = { |f| let a = !$f; let b = f $[$a + 1]; return $b }",
            "bind it with `$f`",
        ),
        (
            "let g = { |run| let a = run; let b = run $[$a + 1]; return $b }",
            "bind it with `$run`",
        ),
        (
            "let g = { |f| let a = if true { !$f } else { !$f }; let b = f $[$a + 1]; return $b }",
            "bind it without",
        ),
        (
            "let g = { |r| let a = !$r[k]; let b = $r[k] $[$a + 1]; return $b }",
            "bind it without",
        ),
        (
            "let g = { |f| let y = !$f; if true { !$f } else { echo a } }",
            "move a use that runs it",
        ),
    ] {
        let err = refused(src, "T0011");
        assert!(
            err.hint().is_some_and(|h| h.contains(bind)),
            "{src}: {err:?}"
        );
        let report = err.report();
        let (at, also) = (report.at.unwrap().span, report.also.unwrap().span);
        assert!(
            also.unwrap().end <= at.unwrap().start,
            "{src}: the binding precedes the use"
        );
    }
    let top = checked("let g = { |f| let b = f $[1]; let a = !$f; return $b }");
    assert!(scheme(&top, "g").contains("{Int → Returns"));
    // Run first, `f` returns what the call applies.
    let top = checked("let g = { |f| let a = !$f; let b = f $[1]; return $b }");
    assert!(scheme(&top, "g").contains("{Returns {Int → Returns"));
    for (src, code) in [
        (
            "let app = { |k mk| let t = !$mk; k $t }; app { |f| let y = !$f; $y } { return { echo hi } }",
            "T0011",
        ),
        (
            "let g = { |f| f $[1]; if true { !$f } else { return { |n| echo $n } } }",
            "T0011",
        ),
        (
            "let g = { |f| let y = !$f; if true { !$f } else { return () }; y $[1] }",
            "T0072",
        ),
        (
            "let g = { |f| let y = !$f; if true { !$f } else { return () }; upper $y }",
            "T0010",
        ),
        ("let g = { |x| return [$x, ()]; echo $x }", "T0057"),
        ("each { |t| let y = !$t; echo $y } [{ return () }]", "T0057"),
    ] {
        refused(src, code);
    }
    checked(
        "let app = { |mk k| let t = !$mk; k $t }; app { return { echo hi } } { |f| let y = !$f; $y }",
    );
}

/// A producer's grade generalises though its payload is weak.
#[test]
fn a_weak_payload_does_not_hold_its_producers_grade() {
    for (definition, call) in [
        ("let f = { return !{env}[MARK] }", "f"),
        (
            "let f = { |n| if $[$n <= 0] { return !{env}[MARK] } else { f $[$n - 1] } }",
            "f $[0]",
        ),
    ] {
        let before = checked(definition);
        let after = checked(&format!("{definition}; let x = {call}"));
        for top in [&before, &after] {
            let (_, producer) = define(top, "f");
            assert!(
                matches!(quantified(producer)[..], [Var::Grade(_)]),
                "{producer:?}"
            );
            assert!(has_weak_residuals(producer));
        }
        assert_eq!(scheme(&before, "f"), scheme(&after, "f"));
        let weak = |name| weak_residuals(define(&after, name).1);
        assert_eq!(weak("f"), weak("x"));
    }
    // A decoder's field may be `()`, as its result may not.
    let definition = "let f = { return !{from-json << '{\"a\": null}'}[a] }";
    for uses in [
        "let x = f; if true { f } else { echo ignored }; to-json $x",
        "if true { f } else { echo ignored }; let x = f; to-json $x",
    ] {
        let top = checked(&format!("{definition}; {uses}"));
        assert_eq!(
            (scheme(&top, "x").as_str(), captures(&top)),
            ("Unit", 0),
            "{uses}"
        );
    }
}

#[test]
fn a_row_met_in_its_own_field_closes_as_a_recursive_record() {
    let top = checked("let f = { |r| let [a: x] = $r; let [b: y] = $x; [$x, $r] }");
    let shown = scheme(&top, "f");
    assert!(
        shown.contains('μ') && shown.contains("a:") && shown.contains("b:"),
        "{shown}"
    );
}

#[test]
fn diagnostics_come_in_source_order() {
    let src = "let g = { |x| echo $x; return [$x, ()] }; let h = { |f| let a = !$f; let b = f $[$a + 1]; return $b }";
    assert_eq!(codes_of(&raw_errors(src)), ["T0057", "T0011"]);
}
