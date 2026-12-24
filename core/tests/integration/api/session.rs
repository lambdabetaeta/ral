//! Successive runs on one [`Shell`]: what a run leaves to the next, and how
//! the next is checked against it.

use crate::common::top_level;

#[cfg(unix)]
use ral_core::authority::grant::value::{FsTable, Grant};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::compile::{CompileError, compile_and_typecheck};
use ral_core::io::terminal::TerminalState;
use ral_core::path::shown;
use ral_core::protocol::Run;
use ral_core::shell::boot::{HostSurface, boot_shell};
use ral_core::shell::load::{LoadError, extend_session};
use ral_core::shell::run::{RunReport, StaticDiagnostics};
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::source::{FileId, SourceOrigin};
use ral_core::syntax::quote_word;
use ral_core::test_access::binding_scheme as scheme_of;
use ral_core::test_helper::fresh_shell;
#[cfg(unix)]
use ral_core::test_helper::{absolute, layer};
use ral_core::typecheck::{TypeErrorKind, Unit};
use ral_core::{Break, Shell, TypeError, Value};

/// A top-level run keeps each binding and `cd` it completed before failing,
/// with a sandbox projected or without.
#[test]
fn top_level_partial_effects_persist_on_error() {
    let shells = [
        fresh_shell(),
        #[cfg(unix)]
        {
            let mut sandboxed = fresh_shell();
            sandboxed.push_session_capabilities(layer(Grant {
                fs: Some(FsTable {
                    read: vec![absolute("/")],
                    write: vec![absolute("/")],
                    ..FsTable::default()
                }),
                ..Grant::default()
            }));
            sandboxed
        },
    ];
    let tmp = tempfile::tempdir().unwrap();
    let dir = shown(ral_core::test_helper::real(tmp.path()).as_path());
    for mut shell in shells {
        let source = format!(
            "let before = 41\ncd {}\nfail [status: 1, message: x]\nlet after = 2",
            quote_word(&dir)
        );
        top_level(&mut shell, &source).expect_err("the run fails");
        let kept = top_level(&mut shell, "return [n: $[$before + 1], dir: !{cwd}]").unwrap();
        assert_eq!(
            kept,
            Value::map([
                ("n".into(), Value::int(42)),
                ("dir".into(), Value::string(dir.as_str()))
            ])
        );
        assert!(shell.scope_lookup("after").is_none());

        // A pattern that fails to match binds none of its names.
        let pattern = "let [[matched], [a, b]] = [[1], [2]]";
        top_level(&mut shell, pattern).expect_err("the inner pattern must fail to match");
        assert!(shell.scope_lookup("matched").is_none());
    }
}

/// Exiting from `within [dir:]` still restores the session cwd.
#[test]
fn within_dir_restores_the_cell_on_exit() {
    let inner = tempfile::tempdir().unwrap();
    std::fs::create_dir(inner.path().join("sub")).unwrap();
    let mut shell = fresh_shell();
    let before = shell.cwd().to_path_buf();
    let exited = top_level(
        &mut shell,
        &format!(
            "within [dir: '{}'] {{ cd sub; exit 0 }}",
            inner.path().display()
        ),
    );
    assert!(matches!(exited, Err(Break::Escape(_))), "got {exited:?}");
    assert_eq!(shell.cwd(), before);
}

/// A session `let` shadows the command of the same name, in every binder:
/// plain, recursive, and destructuring.
#[cfg(unix)]
#[test]
fn session_scope_let_shadows_a_path_command() {
    for (src, want) in [
        ("let cat = 1\nreturn $cat", 1),
        (
            "let cat = { |x| if $[$x <= 0] { return 0 } else { cat $[$x - 1] } }\ncat 3",
            0,
        ),
        ("let [cat, other] = [1, 2]\nreturn $[$cat + $other]", 3),
    ] {
        let mut shell = fresh_shell();
        shell.set_env_var("PATH", "/bin:/usr/bin").unwrap();
        let value = top_level(&mut shell, src).unwrap();
        assert_eq!(value, Value::int(want), "{src}");
    }
}

/// A handler masks itself while its body runs, and is unmasked though the
/// body panics: exarch resumes with the same `Shell` after catching one.
#[test]
fn handler_self_mask_survives_panic_mid_body() {
    static PANICS: [BuiltinEntry; 1] = [BuiltinEntry::new(
        std::borrow::Cow::Borrowed("test-panic"),
        ral_core::typecheck::builtins::scheme::diverges,
        "test-panic  — raise a Rust panic.",
        BuiltinBody::Static(|_, _, _| panic!("test-panic")),
    )];
    let mut shell = boot_shell(
        TerminalState::default(),
        crate::common::prelude(),
        &HostSurface {
            statics: vec![&PANICS],
            ..HostSurface::default()
        },
        ral_core::test_helper::process_cwd(),
    )
    .expect("a test host resolves its baseline");
    let arm = top_level(&mut shell, "return { |args| test-panic }").unwrap();
    shell.install_handler("boom".into(), arm).unwrap();
    let run = std::panic::AssertUnwindSafe(|| top_level(&mut shell, "boom"));
    std::panic::catch_unwind(run).expect_err("the body panics");
    assert!(shell.has_handler("boom"));
}

// ── Schemes across runs ─────────────────────────────────────────────────

/// Check `src` against the live session without evaluating it.
fn check_errors(shell: &Shell, src: &str) -> Vec<TypeError> {
    match compile_and_typecheck(
        src,
        shell.session_schemes(),
        FileId::DUMMY,
        None,
        Unit::Script,
        &mut crate::common::no_modules,
    ) {
        Ok(_) => Vec::new(),
        Err(CompileError::Types(errs)) => errs,
        Err(error) => panic!("front end: {src:?}: {error}"),
    }
}

fn check_codes(shell: &Shell, src: &str) -> Vec<&'static str> {
    check_errors(shell, src)
        .iter()
        .map(|e| e.kind.code())
        .collect()
}

/// Each row's runs leave a session that the later source is checked against.
#[test]
fn a_later_run_is_checked_against_the_schemes_it_inherits() {
    for (runs, later, codes) in [
        (
            &["let f = { return 3 }"][..],
            "f | from-json",
            &["T0011"][..],
        ),
        (&["let f = { echo hi }"], "f | wc -l", &[]),
        (&["let x = 'hello'"], "return $[$x + 1]", &["T0074"]),
        (&["let x = 3", "let x = 'hello'"], "upper $x", &[]),
        // A run that fails before a rebinding leaves the old scheme in place.
        (
            &[
                "let x = 1",
                "fail [status: 1, message: stop]\nlet x = hello",
            ],
            "return $[$x + 1]",
            &[],
        ),
        (
            &["let [x: a, y: b] = [x: 1, y: hello]"],
            "return $[$a + 1]",
            &[],
        ),
        (
            &["let [x: a, y: b] = [x: 1, y: hello]"],
            "return $[$b + 1]",
            &["T0074"],
        ),
        (
            &["let id = { |x| return $x }"],
            "let n = id 1; let s = id hello; return $[$n + 1]",
            &[],
        ),
        (
            &["let id = { |x| return $x }"],
            "let s = id hello; return $[$s + 1]",
            &["T0074"],
        ),
        (
            &["let down = { |n| if $[$n == 0] { return 0 } else { down $[$n - 1] } }"],
            "return $[!{down 3} + 1]",
            &[],
        ),
        (
            &["let xs = []"],
            "let [a] = $xs; let n = $[$a + 1]; let [b] = $xs; $[not $b]",
            &[],
        ),
        // A kind survives the run boundary.
        (
            &["let log = { |n| echo \"n: $n\" }"],
            "log 5\nlog text",
            &[],
        ),
        (
            &["let log = { |n| echo \"n: $n\" }"],
            "log [1, 2]",
            &["T0074"],
        ),
    ] {
        let mut shell = fresh_shell();
        for run in runs {
            let _ = top_level(&mut shell, run);
        }
        assert_eq!(check_codes(&shell, later), codes, "{runs:?}, then {later}");
    }
}

/// A host-installed handler gets the normal text-only command type and a
/// handler-specific diagnostic. Removing its frame makes `$three` unbound.
#[test]
fn handler_visible_to_next_run() {
    let mut sh = fresh_shell();
    let arm = top_level(&mut sh, "return { |args| echo 3 }").unwrap();
    let frame = sh.install_handler("three".into(), arm).unwrap();
    assert_eq!(check_codes(&sh, "three"), Vec::<&str>::new());
    assert_eq!(check_codes(&sh, "return $three"), ["T0041"]);
    let errs = check_errors(&sh, "three [1, 2]");
    let hint = errs[0].hint().expect("the text-only gate");
    assert!(hint.contains("`three` has a handler here"), "{hint}");
    assert!(sh.remove_handler_frame(frame));
    assert_eq!(check_codes(&sh, "return $three"), ["T0071"]);
}

/// A host-bound block keeps its supplied scheme and resolves as a value
/// application: it takes a lambda argument no external command could.
#[test]
fn set_var_block_is_bound_and_usable_as_a_command_head() {
    let mut sh = fresh_shell();
    top_level(&mut sh, "let source = { |x| return $x }").unwrap();
    let block = sh.scope_lookup("source").cloned().unwrap();
    let scheme = scheme_of(&sh, "source").unwrap();
    sh.set_var("head".into(), block, scheme.clone());
    assert_eq!(scheme_of(&sh, "head"), Some(scheme));
    assert_eq!(check_codes(&sh, "head $source"), Vec::<&str>::new());
}

// ─── Decoded data across units ──────────────────────────────────────────────

/// The refusal a run ended in, as text.
fn refusal(result: Settled<Value>) -> String {
    match result {
        Err(Break::Error(e)) => e.describe(),
        other => panic!("the run must be refused, got {other:?}"),
    }
}

const WEAK_DECODER: &str = "let decode = { |s| to-string $s | from-json }";

/// Assert that `source` is refused before it runs, once for each stored name
/// whose undecided shape lies beneath a function or a handle.
#[track_caller]
fn assert_delayed_refusal(sh: &mut Shell, source: &str, expected_names: &[&str]) {
    let errors = check_errors(sh, source);
    let mut names = Vec::new();
    for error in &errors {
        let TypeErrorKind::DelayedResidual { name, .. } = &error.kind else {
            panic!("expected a delayed-residual refusal: {source}: {errors:?}");
        };
        let used = &source[error.pos.expect("a located use").range()];
        assert!(
            used.contains(name.as_str()),
            "{source}: {used:?} must locate {name}"
        );
        names.push(name.as_str());
    }
    names.sort_unstable();
    assert_eq!(
        names, expected_names,
        "one refusal per stored name: {source}"
    );

    let source = format!("let refusal_marker = 1\n{source}");
    let RunReport::Static {
        diagnostics: StaticDiagnostics::Compile(rejection),
        ..
    } = sh.run(Run::captured(source, SourceOrigin::named("<test>")))
    else {
        panic!("a delayed residual must be refused before evaluation");
    };
    assert!(rejection.render().contains("T0083"));
    assert!(sh.scope_lookup("refusal_marker").is_none());
}

/// Whatever route uses a stored function or handle whose result a decoder
/// left undecided, a later unit is refused and the defining unit is not.
#[test]
fn an_undecided_result_beneath_a_thunk_stays_in_its_unit() {
    let spawned = "let h = spawn { to-string '1' | from-json }; let _ = first-settled [$h]";
    for (setup, name, later) in [
        ("", "decode", "let n = decode '1'; return $[$n + 1]"),
        (
            "let apply = { |f x| f $x }",
            "decode",
            "let n = apply $decode '1'; return $[$n + 1]",
        ),
        (
            "let get = { return $decode }",
            "get",
            "let f = get; let n = f '1'; return $[$n + 1]",
        ),
        (
            "let box = [f: $decode]",
            "box",
            "let n = !{$box[f] '1'}; return $[$n + 1]",
        ),
        (
            "let invoke = { |f| let x = decode '1'; f $x }",
            "invoke",
            "invoke { |x| return $[$x + 1] }",
        ),
        (spawned, "h", "let n = await $h; return $[$n + 1]"),
        (spawned, "h", "let n = race [$h]; return $[$n + 1]"),
        (
            spawned,
            "h",
            "case !{poll $h} [\
                `running: { |_| return 0 }, `stopping: { |_| return 0 }, \
                `consumed: { |_| return 0 }, \
                `ready: { |d| case $d[outcome] [\
                    `ok: { |n| return $[$n + 1] }, `err: { |_| return 0 }, \
                    `exited: { |n| return $n }, `stopped: { |_| return 0 }\
                ] }\
            ]",
        ),
        (
            "let h = spawn { return [f: $decode] }; let _ = first-settled [$h]",
            "h",
            "let box = await $h; let n = $box[f] '1'; return $[$n + 1]",
        ),
    ] {
        let setup = format!("{WEAK_DECODER}\n{setup}");
        let mut sh = fresh_shell();
        top_level(&mut sh, &setup).unwrap();
        assert_delayed_refusal(&mut sh, later, &[name]);
        let one_unit = top_level(&mut fresh_shell(), &format!("{setup}\n{later}"));
        assert_eq!(one_unit.unwrap(), Value::int(2), "{later}");
    }
}

#[test]
fn delayed_residual_diagnostics_are_per_name_per_unit() {
    let mut sh = fresh_shell();
    top_level(&mut sh, &format!("{WEAK_DECODER}\nlet other = $decode")).unwrap();
    assert_delayed_refusal(
        &mut sh,
        "let a = $other; let b = $decode; let c = $other; let d = $decode",
        &["decode", "other"],
    );
    let [error] = &check_errors(&sh, "return $decode")[..] else {
        panic!("a value-only use must also be refused");
    };
    let message = error.kind.render_message();
    assert!(
        message.contains("beneath a function or handle"),
        "{message}"
    );
    let hint = error.hint().expect("explain how to decide the shape");
    assert!(hint.contains("define `decode` in this unit"), "{hint}");
}

/// What its unit decided crosses to later units, still polymorphic.
#[test]
fn a_decided_binding_crosses_units_with_its_polymorphism() {
    for (setup, later, value) in [
        (
            "let f = { |x| let d = !{to-string '1' | from-json}; return [item: $x, data: $[$d + 1]] }",
            "let a = f true; let b = f 1; let _ = $[not $a[item]]; return $[$b[item] + $b[data]]",
            3,
        ),
        (
            "let f = { |x| let d = !{to-string '1' | from-json}; return [less: $[$x < $x], data: $[$d + 1]] }",
            "let g = { |x| f $x }; let a = g 1; let b = g hello; return $[$a[data] + $b[data]]",
            4,
        ),
        (
            "let h = spawn { return [f: { |x| return $x }] }; let _ = first-settled [$h]",
            "let box = await $h; let _ = $[not !{$box[f] true}]; return $[!{$box[f] 1} + 1]",
            2,
        ),
        (
            "let doc = !{to-string '{\"a\": {\"b\": {}}}' | from-json}\n\
             let first = fold { |node key| return $node[$key] } $doc ['a']",
            "let b = fold { |node key| return $node[$key] } $doc ['a', 'b']; length !{keys $b}",
            0,
        ),
    ] {
        let mut sh = fresh_shell();
        top_level(&mut sh, setup).unwrap();
        assert_eq!(
            top_level(&mut sh, later).unwrap(),
            Value::int(value),
            "{later}"
        );
        for (misuse, name) in [("g [1]", "g"), ("return $[$doc + 1]", "doc")] {
            if sh.scope_lookup(name).is_some() {
                assert_eq!(check_codes(&sh, misuse), ["T0074"], "{misuse}");
            }
        }
    }
}

#[test]
fn handle_aliases_share_claims_and_poll_does_not_claim() {
    let mut sh = fresh_shell();
    top_level(
        &mut sh,
        "let h = spawn { return 2 }; let _ = first-settled [$h]",
    )
    .unwrap();
    top_level(&mut sh, "let alias = $h; let _ = poll $alias").unwrap();
    assert_eq!(top_level(&mut sh, "await $alias").unwrap(), Value::int(2));
    let message = refusal(top_level(&mut sh, "await $h"));
    assert!(message.contains("already claimed"), "{message}");
}

/// Data a decoder left undecided is admitted by each unit that uses it, ahead
/// of that unit's first statement, whatever stands beside it.
#[test]
fn weak_data_beside_a_decided_function_is_legal_and_readmitted_before_use() {
    let mut sh = fresh_shell();
    top_level(
        &mut sh,
        "let d = !{to-string '{\"a\": \"x\"}' | from-json}; \
         let bundle = [data: $d, inc: { |x| return $[$x + 1] }]",
    )
    .unwrap();
    let used = top_level(&mut sh, "let _ = $bundle[inc] 1; upper $bundle[data][a]").unwrap();
    assert_eq!(used, Value::string("X"));
    let later = "let marker = 1; return $[$d[a] + 1]";
    assert_eq!(check_codes(&sh, later), Vec::<&str>::new());
    let message = refusal(top_level(&mut sh, later));
    assert!(
        message.starts_with("$d: the value at `/a` is the string \"x\""),
        "{message}"
    );
    assert!(sh.scope_lookup("marker").is_none());
}

#[test]
fn a_later_unit_cannot_use_decoded_data_as_unit() {
    let mut sh = fresh_shell();
    top_level(&mut sh, "let x = !{to-string '1' | from-json}").unwrap();
    let later = "let y = if true { return $x } else { return () }";
    let [error] = &check_errors(&sh, later)[..] else {
        panic!("{later}: one refusal");
    };
    assert_eq!(error.kind.code(), "T0074");
    let message = error.message();
    assert!(message.contains("the data read"), "{message}");
}

/// `()` is no type of decoded data, but a `null` no use has judged is read.
#[test]
fn an_undecided_null_is_read_until_a_use_judges_it() {
    let mut sh = fresh_shell();
    top_level(&mut sh, "let x = !{to-string 'null' | from-json}").unwrap();
    top_level(&mut sh, "to-json [id: $x]").unwrap();
    let message = refusal(top_level(&mut sh, "return $[$x + 1]"));
    assert!(message.starts_with("$x: "), "{message}");
    let compared = "let n = !{echo null | from-json}; let c = $[$n < $n]";
    let message = refusal(top_level(&mut fresh_shell(), compared));
    assert!(message.contains("from-json"), "{message}");
}

/// What the defining unit's own uses fixed stays fixed.
#[test]
fn a_later_line_cannot_use_decoded_data_at_a_type_its_unit_did_not() {
    let mut sh = fresh_shell();
    let decoded = "let m = !{to-string '{\"a\": 1}' | from-json}\nlet n = $[$m[a] + 1]";
    top_level(&mut sh, decoded).unwrap();
    assert_eq!(check_codes(&sh, "let k = $[$m[a] * 2]"), Vec::<&str>::new());
    assert_eq!(check_codes(&sh, "let s = upper $m[a]"), ["T0010"]);
}

/// A decoder's comparable residual has one shape throughout its defining unit.
#[test]
fn a_decoder_function_checks_comparison_consistency_within_its_unit() {
    let mut sh = fresh_shell();
    let source = r#"
        let f = { |s| let d = !{to-string $s | from-json}; let _ = $[$d[a] < $d[c]]; return $d }
        let x = f '{"a": 1, "c": 2}'
        let y = f '{"a": "p", "c": "q"}'
    "#;
    let message = refusal(top_level(&mut sh, source));
    assert!(
        message.contains("is text, and this script compares them"),
        "{message}"
    );
    assert!(sh.scope_lookup("x").is_some() && sh.scope_lookup("y").is_none());
}

#[test]
fn extend_session_readmits_session_data_before_its_first_phrase() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("ran");
    let source = format!(
        "to-string ran > {}\nlet y = $[$d + 1]",
        quote_word(&shown(&marker))
    );
    let origin = SourceOrigin::named("lib.ral");
    let mut sh = fresh_shell();
    let extend = |sh: &mut Shell| extend_session(&Mooring::adrift(), sh, &source, &origin, None);
    top_level(&mut sh, "let d = !{to-string '\"s\"' | from-json}").unwrap();

    let Err(LoadError::Run(Break::Error(error))) = extend(&mut sh) else {
        panic!("$d is not an integer");
    };
    let message = error.describe();
    assert!(
        message.contains("$d: the value is the string \"s\""),
        "{message}"
    );
    let site = error.fact(&sh).site().clone();
    assert_eq!((site.script.as_ref(), site.line), ("lib.ral", 2));
    assert!(!marker.exists(), "the source's first phrase must not run");

    top_level(&mut sh, "let d = 1").unwrap();
    extend(&mut sh).expect("the source runs with integer session data");
    assert!(marker.exists());
    assert_eq!(sh.scope_lookup("y"), Some(&Value::int(2)));
}
