//! Wrong programs that try to bring the evaluator a value its types rule out:
//! by decoded data, workers, handlers, `use`, polymorphism, a grant, or a name
//! bound in an earlier run.

use ral_core::fact::Reason;
use ral_core::protocol::Run;
use ral_core::shell::run::{RunReport, StaticDiagnostics};
use ral_core::shell::runtime::{Break, Shell};
use ral_core::source::SourceOrigin;
use ral_core::syntax::quote_word;
use ral_core::test_helper::fresh_shell;

/// Each is `### ` and its verdict, then the program; `>>>` parts its runs.
const PROGRAMS: &str = include_str!("ill_typed.txt");

/// How `source` ends: `runs`, `fails`, `exits`, or the first code of its refusal.
fn verdict(shell: &mut Shell, source: &str) -> String {
    let run = Run::captured(source, SourceOrigin::named("<test>"));
    let report = shell.run(run);
    if let RunReport::Static { diagnostics, .. } = &report {
        let StaticDiagnostics::Compile(rejection) = diagnostics else {
            panic!("{source}: refused by the host")
        };
        return rejection.reports[0].code.unwrap_or("refused").into();
    }
    match report.expect_ran().into_settled() {
        Ok(_) => "runs".into(),
        Err(Break::Error(error)) => match error.reason {
            Reason::Invariant(why) => why.to_string(),
            _ => "fails".into(),
        },
        Err(Break::Escape(_)) => "exits".into(),
    }
}

#[test]
fn no_wrong_program_reaches_the_evaluator_s_own_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let module = tmp.path().join("m.ral");
    std::fs::write(&module, "let val = $[3]\nlet load = { |s| upper $s }\n").unwrap();
    let module = quote_word(&ral_core::path::shown(&module)).into_owned();
    let mut wrong = Vec::new();
    for program in PROGRAMS.split("### ").skip(1) {
        let (expected, source) = program.split_once('\n').expect("a verdict");
        let source = source.replace("MODULE", &module);
        let mut shell = fresh_shell();
        let verdicts: Vec<_> = source
            .split(">>>\n")
            .map(|part| verdict(&mut shell, part))
            .collect();
        let found = verdicts.join(" ");
        if found != expected {
            wrong.push(format!("### {found}\n{source}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.concat());
}
