//! The argv surface itself: how a script's positional arguments reach `args`
//! and `$SCRIPT`, how a script piped on stdin runs, and what becomes of bytes
//! that are not text.  The unit tests in `ral/src/cli.rs` stop at the parsed
//! `Mode`.

use crate::common::{link, output, plugins_ral, ral, ral_command, rc_home, repl, run_with_env};
use ral_core::test_helper::{plugins_source, rc_source};

/// `args` holds the positionals alone, flag-shaped ones forwarded rather than
/// eaten, and a lone hyphen names a script like any other.
#[test]
fn script_positionals_reach_args_and_script() {
    let dir = tempfile::tempdir().unwrap();
    let source = "echo !{length !{args}} ...!{args} !{basename $SCRIPT}\n";
    for name in ["-", "script.ral"] {
        std::fs::write(dir.path().join(name), source).unwrap();
    }
    for (argv, stdout) in [
        (
            &["script.ral", "--version", "-n", "alpha"][..],
            "3 --version -n alpha script.ral\n",
        ),
        (&["script.ral"], "0 script.ral\n"),
        (&["-", "--check", "-ce"], "2 --check -ce -\n"),
        (&["--", "-", "--check"], "1 --check -\n"),
    ] {
        let out = output(ral_command().current_dir(dir.path()).args(argv), "");
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (0, stdout),
            "{argv:?}: {out:?}"
        );
    }
}

#[test]
fn code_options_preserve_code_and_its_arguments() {
    for flag in ["-c", "-lc"] {
        let out = ral(&[flag, "echo ...!{args}", "--version", "--", "-n"]);
        assert_eq!(out.stdout, "--version -- -n\n", "{flag}: {out:?}");
        let out = ral(&[flag, "--version"]);
        assert_ne!(out.status, 0, "{flag}: code became a version request");
    }
}

/// Stdin is one script and no conversation: the rc's startup block does not
/// run, and no value is echoed.  `-s` says so even against `-i`.
#[test]
fn piped_stdin_runs_as_one_script() {
    let (_dir, env) = rc_home(&rc_source(&[("startup", "`set { echo repl-started }")]));
    for args in [&[][..], &["-s"], &["-i", "-s"]] {
        let out = repl(args, &env, "let x = $[2]\n$x\necho $[$x + 1]\n");
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (0, "3\n"),
            "{args:?}: {out:?}"
        );
    }
    let out = repl(
        &["-s"],
        &[],
        "echo hi\nfail [status: 1, message: nope]\necho after\n",
    );
    assert_eq!((out.status, out.stdout.as_str()), (1, "hi\n"), "{out:?}");
    assert!(
        out.stderr.contains("nope") && out.stderr.contains("<stdin>:2:1"),
        "{out:?}"
    );
}

#[test]
fn what_ral_cannot_begin_ends_as_its_own_failure() {
    for (args, status) in [
        (&["--no-such-option"][..], 125),
        (&["--check"], 125),
        (&["/no/such.ral"], 125),
        (&["--help"], 0),
        (&["--version"], 0),
    ] {
        let out = ral(args);
        assert_eq!(out.status, status, "{args:?}: {out:?}");
        assert_eq!(out.stdout.is_empty(), status != 0, "{args:?}: {out:?}");
    }
}

/// The host's variables and arguments may hold any bytes; ral mangles none.
#[cfg(unix)]
#[test]
fn bytes_that_are_not_text_are_left_out_passed_on_or_refused() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let out = output(
        ral_command()
            .args(["-c", "echo !{has !{env} RAL_TEST_BYTES} !{has !{env} PATH}"])
            .env("RAL_TEST_BYTES", OsStr::from_bytes(b"\xff\xfe")),
        "",
    );
    assert_eq!(out.stdout, "false true\n", "{out:?}");

    // A default fills only an absent variable.
    let out = ral_command()
        .args(["-c", "/usr/bin/printenv LANG"])
        .env("LANG", OsStr::from_bytes(b"C.\xff"))
        .output()
        .unwrap();
    assert_eq!(out.stdout, b"C.\xff\n", "{out:?}");

    let out = output(
        ral_command()
            .args(["-c", "echo ran"])
            .arg(OsStr::from_bytes(b"caf\xe9")),
        "",
    );
    assert_eq!((out.status, out.stdout.as_str()), (125, ""), "{out:?}");
    assert!(
        out.stderr.contains("argument 3 is not UTF-8 text"),
        "{out:?}"
    );

    let out = output(
        ral_command()
            .args(["-c", "/bin/echo ok"])
            .env("PATH", OsStr::from_bytes(b"/bin/\xff")),
        "",
    );
    assert_eq!((out.status, out.stdout.as_str()), (0, "ok\n"), "{out:?}");
    assert!(out.stderr.contains("PATH is not valid UTF-8"), "{out:?}");
}

/// Written here and not in the corpus, where git may change line endings.
#[test]
fn crlf_source_lexes_and_runs() {
    let source = "# comment\nlet peek = $[2]\n\necho $[$peek + 1]\necho #'raw\nline'#\n";
    let out = crate::common::run("ral_crlf", &source.replace('\n', "\r\n"));
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (0, "3\nraw\nline\n"),
        "{out:?}"
    );
}

/// Colour goes by where the output goes now, not by what ral started on.
/// `full` stands in for a colour terminal on ral's own stdout.
#[test]
fn colour_follows_the_effective_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("f");
    let at = at.display();
    let script = format!(
        r#"let say = {{ if !{{_ansi-ok}} {{ echo YES }} else {{ echo NO }} }}
let ask = {{ if !{{_ansi-ok}} {{ return yes }} else {{ return no }} }}
say
say | cat
say > '{at}'
cat '{at}'
explain map > '{at}'
let t = from-string < '{at}'
if !{{re-match #'\x1b'# $t}} {{ echo coloured }} else {{ echo plain }}
echo "in a string: !{{ask}}"
let a = ask
echo $a
echo !{{styled red hello}}
echo !{{styled red hello}} > '{at}'
cat '{at}'
"#
    );
    let env = [("RAL_INTERACTIVE_MODE", "full"), ("NO_COLOR", "")];
    let out = run_with_env("colour", &env, &script);
    let red = "\x1b[0;31mhello\x1b[0m";
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (
            0,
            format!("YES\nNO\nNO\nplain\nin a string: yes\nyes\n{red}\n{red}\n").as_str()
        ),
        "{out:?}"
    );
}

/// What a prompt hook returns is shown on ral's terminal, so it takes its colour.
#[test]
fn a_prompt_hooks_styled_text_takes_the_terminals_colour() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.ral");
    let manifest = "[name: p, adds: [`prompt { |p| return \"Q[!{styled blue y}]$p\" }]]";
    std::fs::write(&path, format!("let plugin = {{ |_| {manifest} }}\n")).unwrap();
    let rc = rc_source(&[("prompt", "`set { return \"P[!{styled red x}]\" }")]);
    let (_home, mut env) = rc_home(&rc);
    let file = format!(
        "{}{}",
        link("_p", &path),
        plugins_source("[!{$_p[plugin] [:]}]")
    );
    plugins_ral(&env[0].1, &file);
    env.push(("RAL_INTERACTIVE_MODE", "full".into()));
    for (no_color, prompt) in [
        ("", "Q[\x1b[0;34my\x1b[0m]P[\x1b[0;31mx\x1b[0m]"),
        ("1", "Q[y]P[x]"),
    ] {
        env.push(("NO_COLOR", no_color.into()));
        let out = repl(&["-i"], &env, "");
        assert!(out.stdout.contains(prompt), "{no_color:?}: {out:?}");
        env.pop();
    }
}

#[cfg(unix)]
#[test]
fn an_unfinished_line_is_written_before_a_program_that_follows_it() {
    let out = ral(&["-c", "let t = audit { printf A }; /bin/echo B"]);
    assert_eq!((out.status, out.stdout.as_str()), (0, "AB\n"), "{out:?}");
}
