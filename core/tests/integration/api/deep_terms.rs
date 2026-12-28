//! Shapes whose depth the parser's nesting cap does not bound, compiled
//! through the public entry.  N is past what a walk survives on the compile
//! thread's 64 MB (debug frames run to 13 KB a level), and what drop glue does
//! on the 2 MB test thread.

use ral_core::Builtins;
use ral_core::compile::{CompileError, compile_and_typecheck};
use ral_core::process::{CancelCause, SessionScope};
use ral_core::source::FileId;
use ral_core::typecheck::Unit;

const N: usize = 20_000;

#[test]
fn a_term_deeper_than_the_callers_stack_compiles() {
    // Its check is quadratic, so it only passes what the test thread survives.
    let params = (1..=1_000).map(|i| format!("x{i}")).collect::<Vec<_>>();
    let lets = "let x = $[1]\n".repeat(N);
    let block = |tail: &str| format!("{{\n{lets}return {tail}\n}}");
    for (shape, src, codes) in [
        ("sum", format!("return $[1{}]", "+1".repeat(N)), None),
        (
            "lambda",
            format!("{{ |{}| return 1 }}", params.join(" ")),
            None,
        ),
        ("string", format!("return \"{}\"", "$[1]".repeat(N)), None),
        (
            "failure chain",
            format!("true{}", " ? true".repeat(N)),
            None,
        ),
        (
            "elsif chain",
            format!("if true {{ true }}{}", " elsif true { true }".repeat(N)),
            None,
        ),
        ("block", block("$x"), None),
        (
            "recursive function late in a block",
            format!("{{\n{lets}let f = {{ |n|\n{lets}f $n\n}}\nreturn $x\n}}"),
            None,
        ),
        ("ill-typed block", block("$['x' + 1]"), Some("T0074")),
    ] {
        let checked = compile_and_typecheck(
            &src,
            crate::common::schemes_for(&Builtins::default()),
            FileId::DUMMY,
            None,
            Unit::Script,
            &SessionScope::default().child(),
            &mut crate::common::no_modules,
        );
        match (checked, codes) {
            (Ok(_), None) => {}
            (Err(CompileError::Types(errors)), Some(code)) => {
                assert_eq!(errors[0].kind.code(), code, "{shape}: {errors:?}");
            }
            (other, _) => panic!("{shape}: {:?}", other.map(drop)),
        }
    }
}

/// The check of this one term takes far longer than the stop does to come.
#[test]
fn a_stop_ends_the_check_of_one_long_term() {
    let fail = "fail [status: 1, message: 'x']";
    let src = format!("{fail}{}", format!(" ? {fail}").repeat(N));
    let scope = SessionScope::default().child();
    let checked = std::thread::scope(|threads| {
        threads.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            scope.cancel(CancelCause::TimedOut);
        });
        compile_and_typecheck(
            &src,
            crate::common::schemes_for(&Builtins::default()),
            FileId::DUMMY,
            None,
            Unit::Script,
            &scope,
            &mut crate::common::no_modules,
        )
    });
    assert!(matches!(checked, Err(CompileError::Stopped(_))));
}
