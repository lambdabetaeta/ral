//! Diagnostics on stderr: no ANSI off a terminal, and a runtime error is drawn
//! where it happened, though an earlier run, a worker or a stage compiled the
//! text it happened in.

use crate::common::{Scratch, output, ral, ral_command, rc_home, repl};
use ral_core::test_helper::rc_source;

/// The fault is inside the rc, so the caret points there and not at the line
/// that ran it.
#[test]
fn an_rc_handler_faults_against_the_rc_file() {
    let rc = rc_source(&[(
        "handlers",
        "[:, boom: { |args| fail [status: 1, message: 'nope'] }]",
    )]);
    let line = 1 + rc
        .lines()
        .position(|l| l.contains("fail [status: 1, message: 'nope']"))
        .unwrap();
    assert!(line > 1);
    let (_dir, env) = rc_home(&rc);
    let stderr = repl(&["-i"], &env, "boom\n").stderr;
    assert!(
        stderr.contains(&format!("ral/rc:{line}:"))
            && stderr.contains("fail [status: 1, message: 'nope'] }"),
        "{stderr}"
    );
}

/// A lambda bound on one line and failing on a later one is drawn at its
/// definition: in the prompt line that bound it, or the module that did.
#[test]
fn a_function_faults_at_its_definition_not_at_its_call() {
    let dir = Scratch::new("ral_fault");
    let module = dir.join("mod.ral");
    std::fs::write(
        &module,
        "let boom = { |x| fail [status: 1, message: 'nope'] }\n",
    )
    .unwrap();
    for (lines, at) in [
        (
            "let boom = { |x| fail [status: 1, message: 'nope'] }\nboom 1\n",
            "<stdin>:1:18",
        ),
        ("let m = use 'MOD'\n$m[boom] 1\n", "mod.ral:1:18"),
    ] {
        let lines = lines.replace("MOD", &ral_core::path::shown(&module));
        let stderr = repl(&["-i", "--norc"], &[], &lines).stderr;
        assert!(
            stderr.contains(at) && stderr.contains("fail [status: 1, message: 'nope'] }"),
            "{lines}: {stderr}"
        );
    }
}

/// A file a worker or a stage `use`s is unknown to the run that reports its
/// failure, which crosses resolved.
#[test]
fn a_failure_in_a_module_names_the_module_wherever_it_ran() {
    let dir = Scratch::new("ral_use_fault");
    let module = dir.join("mod.ral");
    std::fs::write(&module, "let z = $[0]\nreturn $[1 / $z]\n").unwrap();
    for script in [
        "use 'MOD'",
        "await !{spawn { use 'MOD'; return 1 }}",
        "let f = { |_| use 'MOD'; cat }\necho x | f ()",
    ] {
        let script = script.replace("MOD", &ral_core::path::shown(&module));
        let out = ral(&["-c", &script]);
        assert_eq!(out.status, 125, "{script}: {out:?}");
        assert!(
            out.stderr.contains("division by zero")
                && out.stderr.contains("mod.ral:2:")
                && !out.stderr.contains("-c:1"),
            "{script}: {}",
            out.stderr
        );
    }
}

#[test]
fn piped_stderr_has_no_ansi() {
    let out = output(
        ral_command()
            .args(["-c", "["])
            .env("TERM", "xterm-256color")
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR_FORCE"),
        "",
    );
    assert!(out.stderr.contains("[L0002]"), "{out:?}");
    assert!(!out.stderr.contains('\x1b'), "{out:?}");
}

#[test]
fn a_run_that_ends_in_a_block_or_a_handle_succeeds_with_a_note() {
    for (script, note) in [
        ("spawn 'w' { echo a }", "value is a handle"),
        ("[n: 1, k: { echo hi }]", "value holds a block"),
    ] {
        let out = ral(&["-c", script]);
        assert_eq!(out.status, 0, "{script}: {out:?}");
        assert!(
            out.stderr.contains(&format!("note: the run's {note}")),
            "{out:?}"
        );

        let out = repl(&["-i", "--norc"], &[], &format!("{script}\n"));
        assert!(out.stdout.contains("`opaque [type: '"), "{out:?}");
        assert!(out.stderr.contains(note), "{out:?}");
    }
    let out = ral(&["-c", "return 5"]);
    assert!(out.status == 0 && !out.stderr.contains("note:"), "{out:?}");

    let out = ral(&["-c", "raise { echo a }"]);
    assert_ne!(out.status, 0, "{out:?}");
    assert!(out.stderr.contains("[T"), "{out:?}");
}
