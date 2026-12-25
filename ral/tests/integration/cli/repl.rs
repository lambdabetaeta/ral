//! A live REPL session: the rc file on disk, the settings it resolves, the
//! terminal and signals it starts with, and the workers the prompt reports.
//! `-i` on a piped stdin enters the loop as a terminal would.

#[cfg(unix)]
use crate::common::{output, ral_command, repl_printed};
use crate::common::{rc_home, repl};
use ral_core::test_helper::rc_source;
#[cfg(unix)]
use std::process::{Command, Stdio};

/// The rc is found and applied; `--norc` on the same home suppresses it.
#[test]
fn rc_theme_bindings_and_startup_reach_a_live_session() {
    let (_dir, env) = rc_home(&format!(
        "let greeting = 'hi-from-rc'\n{}",
        rc_source(&[
            (
                "theme",
                r#"[value-prefix: `set "» ", value-color: `inherit]"#
            ),
            ("startup", "`set { echo started }"),
        ])
    ));
    let out = repl(&["-i"], &env, "$greeting\n");
    assert!(
        out.stdout.contains("started") && out.stdout.contains("» hi-from-rc"),
        "{out:?}"
    );

    // A value prints in ral's own syntax, so the line pastes back, and the loop
    // outlives an error.
    let bare = repl(
        &["-i", "--norc"],
        &env,
        "$nosuchvar\nreturn `ok [x, 'y z']\n",
    );
    assert_eq!(bare.status, 0, "{bare:?}");
    assert!(bare.stdout.contains("=> `ok ['x', 'y z']"), "{bare:?}");
    assert!(!bare.stdout.contains("started"), "{bare:?}");
}

#[test]
fn empty_rc_reports_its_path_and_keeps_the_shell_live() {
    let (_dir, env) = rc_home("");
    let rc = ral_core::path::shown(env[0].1.join("ral/rc"));
    let out = repl(&["-i"], &env, "echo alive\n");
    for part in [
        "[T0081]",
        "`rc` is missing required keys:",
        &format!("{rc}:1:1:"),
        "skipped, since it does not compile",
    ] {
        assert!(out.stderr.contains(part), "{part}: {out:?}");
    }
    assert!(out.stdout.contains("alive"), "{out:?}");
}

/// An rc that exists and cannot be read stops the search: `~/.ralrc` is
/// another configuration.
#[test]
fn an_unreadable_rc_is_reported_and_no_other_is_run() {
    let (_dir, env) = rc_home("");
    let (rc, home) = (env[0].1.join("ral").join("rc"), &env[1].1);
    std::fs::remove_file(&rc).unwrap();
    std::fs::create_dir(&rc).unwrap();
    std::fs::write(home.join(".ralrc"), "let other = 1\n").unwrap();
    let out = repl(&["-i"], &env, "$other\n");
    let said = format!("could not read {rc:?}: is a directory");
    assert!(out.stderr.contains(&said), "{said}: {out:?}");
    assert!(!out.stderr.contains(".ralrc:"), "{out:?}");
    assert!(out.stderr.contains("other"), "{out:?}");
}

/// Beneath a file there is no rc, so `~/.ralrc` is the first that exists.
#[test]
fn an_rc_beneath_a_file_is_no_rc() {
    let (_dir, env) = rc_home("");
    let (xdg, home) = (env[0].1.join("ral"), &env[1].1);
    std::fs::remove_dir_all(&xdg).unwrap();
    std::fs::write(&xdg, "").unwrap();
    let rc = rc_source(&[("startup", "`set { echo from-home }")]);
    std::fs::write(home.join(".ralrc"), rc).unwrap();
    let out = repl(&["-i"], &env, "");
    assert!(out.stdout.contains("from-home"), "{out:?}");
}

/// The rc's tail may be any value of the rc's type.
#[test]
fn a_computed_rc_reaches_the_session() {
    let base = rc_source(&[]).replacen("return", "let base =", 1);
    let (_dir, env) = rc_home(&format!(
        "{base}\nreturn [...$base, theme: [value-prefix: `set \"» \", value-color: `inherit]]"
    ));
    let out = repl(&["-i"], &env, "let n = 41\n$n\n");
    assert!(out.stdout.contains("» 41"), "{out:?}");
}

/// A hung-up terminal fails every write; an unread stderr pipe stands in for it.
#[cfg(unix)]
#[test]
fn an_undeliverable_diagnostic_is_dropped_not_a_panic() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let mut child = ral_command()
        .args(["-i", "--norc"])
        .env("HOME", home.path())
        .env("XDG_STATE_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"no-such-command-anywhere\n").unwrap();
    drop(stdin);
    let out = crate::common::wait_with_timeout(child, std::time::Duration::from_secs(20))
        .expect("the session must end at EOF");
    assert_eq!(out.status, 0);
}

/// login(1) and PAM set the umask, and `nohup` ignores SIGHUP: a shell hands
/// both on.
#[cfg(unix)]
#[test]
fn a_login_shell_passes_on_the_umask_and_the_ignored_signals_it_inherited() {
    let home = tempfile::tempdir().unwrap();
    let out = output(
        Command::new("/bin/sh")
            .args(["-c", "umask 077; trap '' HUP; exec \"$0\" -l -i --norc"])
            .arg(crate::common::ral_bin())
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path()),
        "/bin/sh -c 'umask; kill -HUP $$; echo survived'\n",
    );
    assert!(
        repl_printed(&out, "0077") && repl_printed(&out, "survived"),
        "{out:?}"
    );
}

/// The rc's `umask:` and `limits:` reach children and ral's own creates; a
/// grant's zero core limit wins.
#[cfg(unix)]
#[test]
fn rc_umask_and_limits_reach_children() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, env) = rc_home(&rc_source(&[
        ("umask", "`set '077'"),
        (
            "limits",
            "[open-files: `set $[64], core-bytes: `set $[1048576], stack-bytes: `inherit]",
        ),
    ]));
    let file = env[1].1.join("created");
    let out = repl(
        &["-i"],
        &env,
        &format!(
            "/bin/sh -c 'echo $(umask) $(ulimit -n)'\necho x > '{}'\n\
             grant [exec: [allow: [`absolute /bin/sh]]] {{ /bin/sh -c 'echo core $(ulimit -c)' }}\n",
            file.display()
        ),
    );
    for line in ["0077 64", "core 0"] {
        assert!(repl_printed(&out, line), "{line}: {out:?}");
    }
    let mode = std::fs::metadata(file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_repl_announces_an_unclaimed_worker_once() {
    use crate::common::pty::PtySession;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(15);
    let mut session = PtySession::spawn();
    let mut prompts = 0;
    let mut line = |session: &mut PtySession, line: Option<&str>| {
        if let Some(line) = line {
            session.send_line(line);
        }
        prompts += 1;
        let back = session.wait_until(WAIT, |text| text.matches('❯').count() >= prompts);
        assert!(back, "no prompt #{prompts}: {}", session.text());
    };
    line(&mut session, None);
    line(
        &mut session,
        Some("let h = spawn \"f\" { fail [status: 1, message: boom] }"),
    );
    // A new prompt looks at the worker without claiming it.
    for _ in 0..1000 {
        if session.text().contains("note: worker #") {
            break;
        }
        line(&mut session, Some(""));
    }
    for after in ["echo a", "echo b"] {
        line(&mut session, Some(after));
    }
    session.send_line("exit");
    assert!(session.wait_for_exit(WAIT).success());
    let out = session.finish();
    let notes: Vec<_> = out
        .lines()
        .filter(|line| line.contains("note: worker #"))
        .collect();
    assert!(
        matches!(notes[..], [note] if note.contains("(f) failed: boom")),
        "{out}"
    );
    assert!(!out.contains("dropped a surfaced value"), "{out}");
}

/// Each is claimed before the next prompt could look.
#[cfg(unix)]
#[test]
fn a_repl_never_announces_a_claimed_worker() {
    let out = repl(
        &["-i", "--norc"],
        &[],
        "let a = spawn \"a\" { return 1 }; await $a\n\
         let b = spawn \"b\" { ^sleep 5 }; cancel $b\n^sleep 0.1\necho next\n",
    );
    assert_eq!(out.status, 0, "{out:?}");
    assert!(repl_printed(&out, "next"), "{out:?}");
    for said in ["note: worker #", "dropped a surfaced value"] {
        assert!(
            !out.stdout.contains(said) && !out.stderr.contains(said),
            "{out:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_repl_quit_takes_a_running_worker_down() {
    let start = std::time::Instant::now();
    let out = repl(
        &["-i", "--norc"],
        &[],
        "let h = spawn \"t\" { ^sleep 30 }\nexit\n",
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert!(
        out.stderr.contains("taking down 1 worker still running: #") && out.stderr.contains("(t)"),
        "{out:?}"
    );
}
