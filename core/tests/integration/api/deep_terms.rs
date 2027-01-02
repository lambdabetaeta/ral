//! Shapes whose depth the parser's nesting cap does not bound, compiled
//! through the public entry.  N is past what a walk survives on the compile
//! thread's 64 MB (debug frames run to 13 KB a level), and what drop glue does
//! on a small thread.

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
    check([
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
    ]);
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

/// No type is refused for its depth.
#[test]
fn a_type_is_as_deep_as_its_program_makes_it() {
    // Each line makes the type four levels deeper.
    let branches = |lines: usize| {
        (1..=lines).fold("let a0 = `nil\n".to_owned(), |src, k| {
            let a = format!("$a{}", k - 1);
            src + &format!(
                "let a{k} = if true {{ return `cons [next: {a}] }} else {{ return {a} }}\n"
            )
        })
    };
    // `d` wraps its argument 1024 times.
    let doubled = |wrap: &str, last: &str| {
        let first = format!("let d0 = {{ |x| return {wrap} }}\n");
        let d = (1..=10).fold(first, |src, k| {
            let d = format!("d{}", k - 1);
            src + &format!("let d{k} = {{ |x| {d} !{{{d} $x}} }}\n")
        });
        format!("{d}let d = $d10\n{last}")
    };
    check([
        ("128 branches", branches(128), None),
        ("300 branches", branches(300), None),
        (
            "two lists that differ at the bottom",
            doubled("[$x]", "if true { d $[1] } else { d 'a' }"),
            Some("T0011"),
        ),
        (
            "a call that runs block after block",
            doubled("{ return $x }", "let run = d { |x| return $x }\nrun 1"),
            None,
        ),
    ]);
}

/// Each program's check accepts it, or refuses it first with its code.  What
/// it leaves is dropped on a thread with little stack.
fn check<const N: usize>(programs: [(&str, String, Option<&str>); N]) {
    for (shape, src, code) in programs {
        let checked = compile_and_typecheck(
            &src,
            crate::common::schemes_for(&Builtins::default()),
            FileId::DUMMY,
            None,
            Unit::Script,
            &SessionScope::default().child(),
            &mut crate::common::no_modules,
        );
        match (checked, code) {
            (Ok(program), None) => {
                let small = std::thread::Builder::new().stack_size(64 << 10);
                let dropped = small.spawn(move || drop(program)).expect("a thread");
                dropped.join().expect(shape);
            }
            (Err(CompileError::Types(errors)), Some(code)) => {
                assert_eq!(errors[0].kind.code(), code, "{shape}: {errors:?}");
            }
            (other, _) => panic!("{shape}: {:?}", other.map(drop)),
        }
    }
}
