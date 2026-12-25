//! Shapes whose depth the parser's nesting cap does not bound, compiled
//! through the public entry.  N is past what a walk survives on the 2 MB test
//! thread without it (debug frames run to 13 KB a level), and within what the
//! returned `Toplevel`'s drop glue survives there.

use ral_core::HostSurface;
use ral_core::compile::{CompileError, compile_and_typecheck};
use ral_core::source::FileId;
use ral_core::typecheck::Unit;

const N: usize = 1_000;

#[test]
fn a_term_deeper_than_the_callers_stack_compiles() {
    let params = (1..=N).map(|i| format!("x{i}")).collect::<Vec<_>>();
    let block = |tail: &str| format!("{{\n{}return {tail}\n}}", "let x = $[1]\n".repeat(N));
    for (shape, src, codes) in [
        ("sum", format!("return $[1{}]", "+1".repeat(N)), None),
        (
            "lambda",
            format!("{{ |{}| return 1 }}", params.join(" ")),
            None,
        ),
        ("failure chain", format!("a{}", " ? a".repeat(N)), None),
        (
            "elsif chain",
            format!("if true {{ a }}{}", " elsif true { a }".repeat(N)),
            None,
        ),
        ("block", block("$x"), None),
        ("ill-typed block", block("$['x' + 1]"), Some("T0074")),
    ] {
        let checked = compile_and_typecheck(
            &src,
            crate::common::schemes_for(&HostSurface::default()),
            FileId::DUMMY,
            None,
            Unit::Script,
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
