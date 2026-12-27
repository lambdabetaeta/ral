//! Modules are closed units linked while their importer is checked.  What a
//! script can show is in `tests/run/lang/modules.ral` and `tests/reject/`.

use crate::common::top_level;
use ral_core::test_helper::absolute;

use ral_core::authority::grant::value::{Grant, Side, listed};
use ral_core::diagnostic::Rejection;
use ral_core::fact::{Decision, Observed, Reason, Resource};
use ral_core::path::{CwdPath, shown};
use ral_core::protocol::{Program, Run};
use ral_core::shell::run::{RunReport, StaticDiagnostics};
use ral_core::shell::runtime::{Break, CapturePolicy, Shell};
use ral_core::source::SourceOrigin;
use ral_core::syntax::quote_word;
use ral_core::test_helper::{fresh_shell, layer};
use ral_core::{Value, View};
use std::path::{Path, PathBuf};

fn scratch() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = ral_core::test_helper::real(tmp.path())
        .as_path()
        .to_path_buf();
    (tmp, root)
}

/// The path of a new module `name` in `root` holding `source`.
fn module(root: &Path, name: &str, source: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, source).unwrap();
    path
}

fn use_module(path: &Path) -> String {
    format!("use {}", quote_word(&shown(path)))
}

fn answer_of(module: &Value) -> i64 {
    match crate::common::field(module, "answer")
        .as_ref()
        .map(Value::view)
    {
        Some(View::Int(answer)) => answer,
        other => panic!("expected an integer answer, got {other:?}"),
    }
}

fn reading(read: &[&Path], deny: &[&Path]) -> Grant {
    Grant {
        allow: Side {
            read: listed(read.iter().map(absolute)),
            ..Side::default()
        },
        deny: Side {
            read: listed(deny.iter().map(absolute)),
            ..Side::default()
        },
    }
}

#[track_caller]
fn refused(shell: &mut Shell, program: impl Into<Program>) -> Rejection {
    match shell.run(Run::captured(program, SourceOrigin::named("<importer>"))) {
        RunReport::Static {
            diagnostics: StaticDiagnostics::Compile(rejection),
            ..
        } => rejection,
        RunReport::Static { .. } => panic!("expected a compile refusal"),
        RunReport::Checked { .. } => panic!("the importer must not check"),
        RunReport::Ran { .. } => panic!("the importer must not reach evaluation"),
    }
}

/// The longest chain the checker admits is one the machine can run.
#[test]
fn every_chain_of_uses_that_checks_also_runs() {
    let (_tmp, root) = scratch();
    let mut next = module(&root, "m0.ral", "let answer = $[0]\n");
    for n in 1..23 {
        let source = format!("let m = {}\nlet answer = 0\n", use_module(&next));
        next = module(&root, &format!("m{n}.ral"), &source);
    }
    let ran = top_level(&mut fresh_shell(), &use_module(&next));
    assert!(ran.is_ok(), "23 files: {ran:?}");

    let source = format!("let m = {}\n", use_module(&next));
    let past = module(&root, "m23.ral", &source);
    let rendered = refused(&mut fresh_shell(), use_module(&past)).render();
    assert!(rendered.contains("depth"), "{rendered}");
}

/// Checker and runtime alike export the last binding of a name, with its type.
#[test]
fn a_shadowed_undecided_definition_is_not_a_public_export() {
    let (_tmp, root) = scratch();
    let source = "let answer = echo 3 | from-json\nlet answer = $[42]\n";
    let load = use_module(&module(&root, "shadowed.ral", source));
    let source = format!("let m = {load}; return $[$m[answer] + 1]");
    assert_eq!(
        top_level(&mut fresh_shell(), &source).unwrap(),
        Value::int(43)
    );
}

#[test]
fn a_closure_keeps_the_checked_type_and_value_of_an_earlier_shadowed_binding() {
    let (_tmp, root) = scratch();
    let captured = module(
        &root,
        "captured.ral",
        "let config = echo 40 | from-json\n\
         let captured = { return $[$config + 2] }\n\
         let config = 'replacement'\n\
         let answer = captured\n",
    );
    let loaded = top_level(&mut fresh_shell(), &use_module(&captured))
        .expect("shadowing changes the export, not what the closure captured");
    assert_eq!(answer_of(&loaded), 42);

    let undecided = module(
        &root,
        "undecided.ral",
        "let config = echo 40 | from-json\n\
         let captured = { return $config }\n\
         let config = 'replacement'\n",
    );
    let rejection = refused(&mut fresh_shell(), use_module(&undecided));
    let nested = rejection.nested.expect("the captured shape is undecided");
    let [report] = nested.reports.as_slice() else {
        panic!("only the closure is an undecided export");
    };
    let text = |label: &Option<ral_core::diagnostic::Label>| {
        &nested.source.as_str()[label.as_ref().and_then(|l| l.span).unwrap().range()]
    };
    assert!(text(&report.at).contains("let captured"));
    assert!(text(&report.also).contains("from-json"));
}

#[test]
fn modules_see_neither_session_bindings_nor_the_importers_lets() {
    let (_tmp, root) = scratch();
    let path = module(&root, "reads-caller.ral", "let answer = $caller\n");
    let mut shell = fresh_shell();
    top_level(&mut shell, "let caller = $[41]").expect("seed a checked session binding");
    for prefix in ["", "let caller = $[42];"] {
        let rejection = refused(&mut shell, format!("{prefix} {}", use_module(&path)));
        let nested = rejection.nested.expect("the module cannot resolve caller");
        assert_eq!(nested.source.origin().file(), Some(path.as_path()));
        assert!(nested.render().contains("undefined variable: $caller"));
    }
}

#[test]
fn module_evaluation_uses_sigma_not_the_callers_shadow_of_the_prelude() {
    let (_tmp, root) = scratch();
    let path = module(&root, "m.ral", "let answer = identity $[42]\n");
    let mut shell = fresh_shell();
    top_level(&mut shell, "let identity = { |value| return $[7] }")
        .expect("the session can shadow a prelude function");
    let loaded = top_level(&mut shell, &use_module(&path))
        .expect("the module runs under the same sigma it checked against");
    assert_eq!(answer_of(&loaded), 42);
}

#[test]
fn fileless_written_paths_use_the_check_time_cwd() {
    let (_tmp, root) = scratch();
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    module(&root, "m.ral", "let answer = $[42]\n");
    module(&elsewhere, "m.ral", "let answer = $[7]\n");
    let mut shell = fresh_shell();
    shell.seed_cwd(CwdPath::new(root).unwrap());
    let elsewhere = quote_word(&shown(&elsewhere)).into_owned();
    for source in [
        format!("within [dir: {elsewhere}] {{ use m.ral }}"),
        format!("cd {elsewhere}; use 'm.ral'"),
    ] {
        let loaded = top_level(&mut shell, &source).expect("a cwd set at run time relinks nothing");
        assert_eq!(answer_of(&loaded), 42, "{source}");
    }
}

/// Linking precedes evaluation, so nothing in the importer catches or skips a
/// module that cannot be read or checked.
#[test]
fn a_module_that_cannot_be_linked_is_a_compile_error() {
    let (_tmp, root) = scratch();
    let non_utf8 = root.join("non-utf8.ral");
    std::fs::write(&non_utf8, [0xff]).unwrap();
    std::fs::create_dir(root.join("directory.ral")).unwrap();
    let mut shell = fresh_shell();
    for path in [
        root.join("missing.ral"),
        root.join("directory.ral"),
        module(&root, "unparsed.ral", "$["),
        module(&root, "mistyped.ral", "let answer = $[1 + true]"),
        non_utf8,
    ] {
        let source = format!(
            "fail [status: 1, message: 'must not start']; if false {{ {} }}",
            use_module(&path)
        );
        let rendered = refused(&mut shell, source).render();
        assert!(rendered.contains(&shown(&path)), "{rendered}");
    }
}

#[test]
fn check_links_modules_without_evaluating_either_unit_or_installing_bindings() {
    let (_tmp, root) = scratch();
    let path = module(
        &root,
        "m.ral",
        "let answer = $[42]\nfail [status: 1, message: 'module must not run']\n",
    );
    let load = use_module(&path);
    let mut shell = fresh_shell();
    let source = format!("let loaded = {load}; fail [status: 1, message: 'importer must not run']");
    let report = shell.run(Run::captured(
        Program::Check(source),
        SourceOrigin::named("<importer>"),
    ));
    assert!(matches!(report, RunReport::Checked { .. }));
    assert!(shell.scope_lookup("loaded").is_none());

    module(&root, "m.ral", "let answer = $[1 + true]\n");
    let rendered = refused(&mut shell, Program::Check(load)).render();
    assert!(rendered.contains(&shown(&path)), "{rendered}");
}

#[test]
fn separate_checks_reload_modules_but_a_checked_thunk_keeps_its_linked_ir() {
    let (_tmp, root) = scratch();
    let load = use_module(&module(&root, "m.ral", "let answer = $[1]\n"));
    let mut shell = fresh_shell();
    top_level(&mut shell, &format!("let load = {{ {load} }}")).expect("link the thunk's module");

    module(&root, "m.ral", "let answer = 'new'\n");
    let old = top_level(&mut shell, "load").expect("a checked thunk does not reread its module");
    assert_eq!(answer_of(&old), 1);
    let new = top_level(&mut shell, &format!("let m = {load}; upper $m[answer]"))
        .expect("a separate check reads the new export and its new type");
    assert_eq!(new, Value::string("NEW"));

    module(&root, "m.ral", "let =");
    let old = top_level(&mut shell, "load").expect("even invalid disk contents do not relink IR");
    assert_eq!(answer_of(&old), 1);
    refused(&mut shell, load);
}

#[test]
fn the_session_grant_judges_module_reads_before_lexical_grants_run() {
    let (_tmp, root) = scratch();
    let load = use_module(&module(&root, "m.ral", "let answer = $[42]\n"));
    let mut shell = fresh_shell();
    let allowed = layer(reading(&[&root], &[]));
    let loaded = shell.with_layer(allowed, |shell| {
        top_level(shell, &format!("grant [allow: [read: []]] {{ {load} }}"))
    });
    assert_eq!(
        answer_of(&loaded.expect("the read precedes the lexical grant")),
        42
    );

    let root = quote_word(&shown(&root)).into_owned();
    let source = format!("grant [allow: [read: [`absolute {root}]]] {{ {load} }}");
    let rejection = shell.with_layer(layer(reading(&[], &[])), |shell| refused(shell, source));
    let rendered = rejection.render();
    assert!(
        rendered.contains("grant does not allow read access"),
        "{rendered}"
    );
}

#[test]
fn a_session_read_refusal_does_not_reveal_whether_the_module_exists() {
    let (_tmp, root) = scratch();
    let load = use_module(&root.join("withheld.ral"));
    let denied = layer(reading(&[], &[]));
    let mut shell = fresh_shell();
    let absent = shell.with_layer(denied.clone(), |shell| refused(shell, load.clone()));
    module(&root, "withheld.ral", "let = 'this must not be read'");
    let present = shell.with_layer(denied, |shell| refused(shell, load));
    assert_eq!(absent.render(), present.render());
    assert!(
        present.nested.is_none(),
        "the withheld module was never checked"
    );
}

#[test]
fn check_time_read_refusals_survive_in_the_trail_at_the_responsible_use() {
    let (_tmp, root) = scratch();
    let inner = module(&root, "inner.ral", "let answer = $[42]\n");
    let outer = module(
        &root,
        "outer.ral",
        "# nested load\n\nlet m = use 'inner.ral'\n",
    );
    let denied = layer(reading(&[&root], &[&inner]));
    let mut shell = fresh_shell();
    for (path, script, line, col) in [
        (&inner, "<importer>".to_owned(), 2, 5),
        (&outer, shown(&outer), 3, 13),
    ] {
        let source = format!("# importer\n{}", use_module(path));
        for program in [Program::Source(source.clone()), Program::Check(source)] {
            let run = Run {
                trail: Some(CapturePolicy::Off),
                ..Run::captured(program, SourceOrigin::named("<importer>"))
            };
            let report = shell.with_layer(denied.clone(), |shell| shell.run(run));
            let RunReport::Static { trail, .. } = report else {
                panic!("the session grant must refuse the check");
            };
            let [observation] = trail.as_slice() else {
                panic!("one withheld read must produce one observation: {trail:?}");
            };
            let site = &observation.site;
            assert_eq!(
                (site.script.as_ref(), site.line, site.col),
                (&*script, line, col)
            );
            let Observed::Check(check) = &observation.what else {
                panic!("expected the check-time fs refusal: {observation:?}");
            };
            assert_eq!(
                (check.resource, check.decision()),
                (Resource::Fs, Decision::Denied)
            );
            assert_eq!(check.fields["op"], "read");
            assert_eq!(check.fields["path"], shown(&inner));
        }
    }
}

#[test]
fn the_lexical_grant_still_governs_what_a_linked_module_does() {
    let (_tmp, root) = scratch();
    let data = module(&root, "data", "secret");
    let source = format!("let text = from-string < {}\n", quote_word(&shown(&data)));
    let load = use_module(&module(&root, "reads-data.ral", &source));
    let ended = top_level(
        &mut fresh_shell(),
        &format!("grant [allow: [read: []]] {{ {load} }}"),
    );
    assert!(
        matches!(&ended, Err(Break::Error(e)) if matches!(e.reason, Reason::Denied(_))),
        "{ended:?}"
    );
}

#[test]
fn cycles_and_depth_limits_are_compile_errors_with_the_load_chain() {
    let (_tmp, root) = scratch();
    let a = module(&root, "a.ral", "let b = use 'b.ral'\n");
    let b = module(&root, "b.ral", "let a = use 'a.ral'\n");
    for index in 0..23 {
        let source = format!("let next = use '{}.ral'\n", index + 1);
        module(&root, &format!("{index}.ral"), &source);
    }
    let last = module(&root, "23.ral", "let answer = $[42]\n");
    for (first, says, chained) in [(&a, "cycle", &b), (&root.join("0.ral"), "depth", &last)] {
        let rendered = refused(&mut fresh_shell(), Program::Check(use_module(first))).render();
        for part in [says, &shown(first), &shown(chained)] {
            assert!(rendered.contains(part), "{part}: {rendered}");
        }
    }
}

/// Each file binds the next one twice; every one is read once in a check, and
/// each check reads it again.
#[test]
fn a_check_links_a_shared_module_once() {
    let (_tmp, root) = scratch();
    for index in 0..21 {
        let next = format!("use '{}.ral'", index + 1);
        let source = format!("let _one = {next}\nlet _two = {next}\n");
        module(&root, &format!("{index}.ral"), &source);
    }
    module(&root, "21.ral", "let answer = $[42]\n");
    let mut shell = fresh_shell();
    let source = use_module(&root.join("0.ral"));
    for _ in 0..2 {
        let before = shell.sources().next_id().0;
        let check = Program::Check(source.clone());
        let report = shell.run(Run::captured(check, SourceOrigin::named("<importer>")));
        assert!(matches!(report, RunReport::Checked { .. }));
        assert_eq!(shell.sources().next_id().0 - before, 1 + 22);
    }
}

/// An imported handler is checked by its closed type, through a re-export as
/// from its own module: a command handler runs, any other is refused where it
/// is installed.
#[test]
fn an_imported_handler_is_judged_by_its_exported_type() {
    let (_tmp, root) = scratch();
    let relay = use_module(&module(
        &root,
        "relay.ral",
        "let imported = use 'handlers.ral'\nlet bundle = $imported[bundle]\n",
    ));
    let named = "handlers: [:, foo: $m[bundle][arm]]";
    let catch_all = "handler: $m[bundle][arm]";
    for (arm, option, output) in [
        ("{ |args| echo handled }", named, Some("handled")),
        ("{ |name args| echo $name }", catch_all, Some("foo")),
        (
            "[:, foo: { |args| echo handled }]",
            "handlers: $m[bundle][arm]",
            Some("handled"),
        ),
        ("{ |args| return $[7] }", named, None),
        ("{ echo handled }", named, None),
        ("{ |args| echo handled }", catch_all, None),
        (
            "[:, foo: { |args| return 7 }]",
            "handlers: $m[bundle][arm]",
            None,
        ),
    ] {
        module(
            &root,
            "handlers.ral",
            &format!("let bundle = [arm: {arm}]\n"),
        );
        let source = format!("let m = {relay}; let text = within [{option}] {{ foo }}; $text");
        let mut shell = fresh_shell();
        if let Some(output) = output {
            let text = top_level(&mut shell, &source).expect("the export is a command handler");
            assert_eq!(text, Value::string(output), "{arm}");
        } else {
            let rejection = refused(&mut shell, Program::Check(source));
            assert!(
                rejection.nested.is_none(),
                "{arm}: the module itself checks"
            );
        }
    }
}

#[test]
fn a_modules_failure_gets_its_loaders_context_once() {
    let (_tmp, root) = scratch();
    let inner = module(
        &root,
        "inner.ral",
        "fail [status: 1, message: 'use: user text']",
    );
    let outer = module(&root, "outer.ral", "use 'inner.ral'");
    let mut shell = fresh_shell();
    for path in [&inner, &outer] {
        let Err(Break::Error(error)) = top_level(&mut shell, &use_module(path)) else {
            panic!("expected a module error");
        };
        assert_eq!(error.context(), Some("use"));
        let record = error.fact(&shell);
        assert_eq!(
            record.reason(),
            &Reason::raised(std::num::NonZeroU8::MIN, "use: user text")
        );
        assert_eq!(record.frame(), "fail");
        assert_eq!(record.site().script.as_ref(), shown(&inner));
    }
}
