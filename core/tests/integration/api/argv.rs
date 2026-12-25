//! Handler arms, argv builtins and externals take variadic arguments.
//! The checker rejects known invalid external argument types; launch also
//! checks argument shapes hidden by polymorphism.

#[cfg(unix)]
use crate::common::under_grant;

use ral_core::Error;
use ral_core::protocol::Run;
use ral_core::shell::runtime::Break;
use ral_core::source::SourceOrigin;
use ral_core::test_helper::fresh_shell;

/// The error `src`, which checks, ends in.
fn failure(src: &str) -> Error {
    let run = Run::captured(src, SourceOrigin::named("<argv-convention>"));
    match fresh_shell().run(run).expect_ran().into_settled() {
        Err(Break::Error(e)) => e,
        other => panic!("{src:?}: expected a refusal, got {other:?}"),
    }
}

/// A parameter's shape is not known to the checker, so launch refuses it with
/// the way to write it; a spread is judged by what it holds, here nothing.
#[test]
fn a_polymorphic_argument_is_left_to_the_spawn() {
    for (value, idiom) in [
        ("[a, b]", "..."),
        ("[a: 1]", "to-json"),
        ("`ok 1", "`case`"),
    ] {
        let e = failure(&format!("let show = {{ |v| cat $v }}; show {value}"));
        assert!(e.hints().is_empty(), "intrinsic advice is not cached");
        let advice = e.reason.advice();
        assert!(advice[0].contains(idiom), "{advice:?}");
        assert!(e.plain().contains(&advice[0]));
    }
    let empty = "let none = filter { |xs| return $[false] } $[[[1], [2]]]; echo ...$none";
    let run = Run::captured(empty, SourceOrigin::named("<argv-convention>"));
    let ended = fresh_shell().run(run).expect_ran().into_settled();
    assert!(ended.is_ok(), "{ended:?}");
}

/// A stub that takes what the program would not is a wrong stub.  A base
/// command's stand-in takes what the command takes.
#[test]
fn a_handler_takes_no_argument_the_program_would_refuse() {
    for frame in [
        "handlers: [:, probe: { |a| return () }]",
        "handler: { |n a| return () }",
    ] {
        for call in ["probe $v", "probe ...[$v]"] {
            for (value, idiom) in [
                ("[1, 2]", "..."),
                ("[a: 1]", "to-json"),
                ("`ok 1", "`case`"),
            ] {
                let src = format!("within [{frame}] {{ let f = {{ |v| {call} }}; f {value} }}");
                let advice = failure(&src).reason.advice();
                assert!(advice[0].contains(idiom), "{src}: {advice:?}");
            }
            let src = format!("within [{frame}] {{ let f = {{ |v| {call} }}; f {{ 1 }} }}");
            failure(&src);
            let src = format!(r#"within [{frame}] {{ let f = {{ |v| {call} }}; f "a\u{{0}}b" }}"#);
            failure(&src);
        }
    }
    let base = "within [handlers: [:, echo: { |a| return () }]] { let f = { |v| echo $v }; f $[[1, 2]]; f `ok }";
    let run = Run::captured(base, SourceOrigin::named("<argv-convention>"));
    let ended = fresh_shell().run(run).expect_ran().into_settled();
    assert!(ended.is_ok(), "{ended:?}");
}

/// A grant refusal outranks an argument's runtime shape, alone and as a
/// direct stage.
#[cfg(unix)]
#[test]
fn a_grant_refusal_outranks_the_shape_of_an_argument() {
    for call in ["/bin/echo $v", "/bin/echo $v | /bin/cat"] {
        let show = under_grant("show [a: 1]");
        let e = failure(&format!("let show = {{ |v| {call} }}; {show}"));
        let said = e.describe();
        assert!(said.contains("denied by active grant"), "{call}: {said}");
    }
}
