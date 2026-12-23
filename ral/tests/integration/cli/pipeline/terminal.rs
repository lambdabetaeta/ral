//! Foreground handoff and Ctrl-C through a pty: the pipeline's group owns the
//! terminal, and the key pressed on it is the run's.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use super::{probe, report, tagged};
use crate::common::pty::PtySession;
use crate::common::{mkfifo, output, ral_command};
use std::io::Write;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(8);
const CTRL_C: u8 = 0x03;
const CTRL_BACKSLASH: u8 = 0x1c;

/// `line` is on a line of its own, so it is output and no echo of the typing.
fn printed(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

/// Whether the prompt came back after the one that took the line.
fn prompted_again(session: &mut PtySession) -> bool {
    session.wait_until(WAIT, |t| t.matches("❯").count() >= 2)
}

#[test]
fn a_foreground_job_owns_the_terminal_before_its_program_runs() {
    for job in [
        format!("printf \"\" | {}", probe("post")),
        format!("sh -c '{}'", report("post")),
    ] {
        let mut session = PtySession::spawn();
        session.send_line(&job);
        let returned = prompted_again(&mut session);
        let text = session.finish();
        assert!(returned, "{text}");
        let pgid = tagged(&text, "pgid:post").expect("the program reports its group");
        assert_eq!(tagged(&text, "tcpgrp:post"), Some(pgid), "{text}");
    }
}

/// The key pressed on a lent terminal is the run's: `attempt` cannot swallow
/// it, the line stops, and the session lives on.
#[test]
fn a_key_on_a_lent_terminal_stops_the_line_and_not_the_shell() {
    for (job, key) in [
        ("sleep 30", CTRL_C),
        ("sleep 30", CTRL_BACKSLASH),
        ("sleep 30 | cat", CTRL_C),
        // The group's only process is the anchor, which must hear the key.
        (
            "!{ let go = { |n| echo tick; go $n }; go 0 } | !{ from-lines; return () }",
            CTRL_C,
        ),
        // The verdict is the earlier stage's, yet the frame is struck.
        ("sh -c #'exit 3'# | sleep 30", CTRL_C),
        // Every stage exits 0: only the pipeline's own ear knows of the key.
        (
            "sh -c #'trap \"exit 0\" INT; while :; do :; done'# | sh -c #'trap \"exit 0\" INT; while read x; do :; done'#",
            CTRL_C,
        ),
    ] {
        let line = format!("attempt {{ {job} }}; echo $[1234*2]");
        let mut session = PtySession::spawn();
        session.send_line(&line);
        session.wait_for_lent_terminal(WAIT);
        session.send([key]);
        let ended = prompted_again(&mut session);
        session.send_line("echo $[2*3]");
        let lives = session.wait_until(WAIT, |t| printed(t, "6"));
        let text = session.finish();
        assert!(ended, "{job}, key {key}: no prompt came back: {text}");
        assert!(!printed(&text, "2468"), "{job}, key {key}: ran on: {text}");
        assert!(lives, "{job}, key {key}: the shell died: {text}");
    }
}

/// A command that catches the key and carries on has handled it, however soon
/// after its first word the key comes.
#[test]
fn a_key_the_lent_command_handles_does_not_stop_the_line() {
    let mut session = PtySession::spawn();
    session.send_line(
        "sh -c #'trap \"echo caught$((6*7))\" INT; echo set$((6*7)); read x; echo alive$((6*7))'#; echo $[1234*2]",
    );
    assert!(session.wait_until(WAIT, |t| t.contains("set42")));
    session.send([CTRL_C]);
    let caught = session.wait_until(WAIT, |t| t.contains("caught42"));
    // The key ends a `read` it finds waiting; one it preceded wants a line.
    session.send_line("");
    let ran_on = session.wait_until(WAIT, |t| t.contains("alive42") && printed(t, "2468"));
    assert!(caught && ran_on, "{}", session.finish());
}

/// Ctrl-C while a capture shares ral's own group reaches that group alone: a
/// worker spawned beforehand runs on to its end.
#[test]
fn ctrl_c_during_a_foreground_capture_spares_a_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (gate, marker) = (dir.path().join("gate"), dir.path().join("worker-done"));
    mkfifo(&gate);
    // Open at both ends, so that neither this test nor the worker waits to open it.
    let mut open = std::fs::File::options()
        .read(true)
        .write(true)
        .open(&gate)
        .unwrap();
    let mut session = PtySession::spawn();
    session.send_line(&format!(
        "let h = spawn {{ sh -c #'read go < \"{}\"; : > \"{}\"'# }}; \
         let x = !{{ sh -c #'echo held$((6*7)) >&2; exec sleep 30'# }}",
        gate.display(),
        marker.display()
    ));
    let held = session.wait_until(WAIT, |t| t.contains("held42"));
    assert!(held, "{}", session.text());
    assert_eq!(
        session.foreground_pgid(),
        Some(session.pid()),
        "a capture must not be lent the terminal"
    );
    session.send([CTRL_C]);
    assert!(prompted_again(&mut session), "{}", session.text());
    open.write_all(b"go\n").unwrap();
    let spared = session.poll_until(WAIT, |_| marker.exists());
    assert!(spared, "the worker never finished: {}", session.finish());
}

/// A worker's external leads a session of its own, with no controlling
/// terminal to open.
#[test]
fn a_workers_external_cannot_open_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let (reach, apart) = (dir.path().join("reach"), dir.path().join("apart"));
    let mut session = PtySession::spawn();
    session.send_line(&format!(
        "spawn {{ sh -c #'true 3</dev/tty && touch \"{}\" || touch \"{}\"'# }}",
        reach.display(),
        apart.display()
    ));
    let settled = session.poll_until(WAIT, |_| reach.exists() || apart.exists());
    let text = session.finish();
    assert!(settled && apart.exists() && !reach.exists(), "{text}");
}

/// `/bin/sh` leading a session on a terminal, running `line` with `$0` as ral,
/// `$1` a file holding `script`, and `$2` one holding two lines of data.
fn under_sh(dir: &Path, line: &str, script: &str) -> PtySession {
    let (program, data) = (dir.join("script.ral"), dir.join("data"));
    std::fs::write(&program, script).unwrap();
    std::fs::write(&data, "first\nsecond\n").unwrap();
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", line])
        .arg(ral_command().get_program())
        .args([program, data])
        .current_dir(dir)
        .env("PATH", "/usr/bin:/bin")
        .env("RAL_INTERACTIVE_MODE", "minimal");
    PtySession::spawn_command(sh)
}

/// stdin being data takes nothing from the terminal: a ral that leads its group
/// lends it, restores its modes, and asks there, whatever stderr is.
#[test]
fn an_external_of_a_script_reading_a_file_is_lent_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = under_sh(
        dir.path(),
        r#"exec "$0" "$1" < "$2" 2>errors"#,
        "sh -c #'stty -echo </dev/tty; echo up; IFS= read -r x </dev/tty; echo got:$x'#\n\
         let answer = !{ask \"name? \"}\n\
         echo \"asked:$answer\"\n\
         let data = !{from-string}\n\
         echo \"data:$data\"",
    );
    let up = session.wait_until(WAIT, |t| printed(t, "up"));
    assert!(up, "{}", session.finish());
    session.send_line("typed");
    let asked = session.wait_until(WAIT, |t| t.contains("name? "));
    assert!(asked, "{}", session.finish());
    session.send_line("ada");
    let status = session.wait_for_exit(WAIT);
    let echoes = session
        .termios()
        .local_modes
        .contains(rustix::termios::LocalModes::ECHO);
    let text = session.finish();
    assert!(status.success() && echoes, "{status}, {echoes}: {text}");
    for line in ["got:typed", "asked:ada", "data:first", "second"] {
        assert!(printed(&text, line), "{line}: {text}");
    }
}

/// Without a controlling terminal, or in its background, ral lends nothing,
/// refuses to ask, and runs to its end.
#[test]
fn a_ral_outside_the_foreground_lends_nothing() {
    const SCRIPT: &str = "sh -c #'true 3</dev/tty && echo reached || echo apart'#\n\
        try { let a = !{ask \"name? \"}; echo $a } { |e| echo $e[message] }\n\
        echo done";
    const REFUSED: &str = "this run may not use the terminal";

    let dir = tempfile::tempdir().unwrap();
    let mut session = under_sh(dir.path(), r#"set -m; "$0" "$1" < "$2" & wait"#, SCRIPT);
    let done = session.wait_until(WAIT, |t| printed(t, "done"));
    let text = session.finish();
    let refused = printed(&text, "apart") && printed(&text, REFUSED);
    assert!(done && refused, "background: {text}");

    let mut alone = ral_command();
    alone.args(["-c", SCRIPT]);
    unsafe {
        alone.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let out = output(&mut alone, "");
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (0, format!("apart\n{REFUSED}\ndone\n").as_str()),
        "no terminal: {out:?}"
    );
}

/// In `peer | ral script` and `ral script < data | peer`, `peer` shares ral's
/// group: a loan would put it in the background, and its read of the terminal
/// would fail. `ask` lends nothing, and is answered.
#[test]
fn a_ral_sharing_its_group_leaves_the_terminal_to_its_peer() {
    const PEER: &str = r#": < up; echo up >/dev/tty; IFS= read -r x </dev/tty
        echo "peer:$x" >/dev/tty; : > read"#;
    for line in [
        format!(r#"{{ {PEER}; }} | "$0" "$1""#),
        // Job control, as at a prompt: ral, the first of the pipeline, leads it.
        format!(r#"set -m; "$0" "$1" < "$2" | {{ {PEER}; cat >/dev/tty; }}"#),
    ] {
        let dir = tempfile::tempdir().unwrap();
        mkfifo(&dir.path().join("up"));
        mkfifo(&dir.path().join("read"));
        // Were the external lent the terminal, it would open `up` only once it held it.
        let mut session = under_sh(
            dir.path(),
            &line,
            "sh -c #'if true 3</dev/tty; then until [ $(ps -o tpgid= -p $$) -eq $$ ]; do :; done; fi 2>/dev/null\n\
             : > up; : < read'#\n\
             let answer = !{ask \"name? \"}\n\
             echo \"asked:$answer\"",
        );
        let ran = session.wait_until(WAIT, |t| printed(t, "up"));
        assert!(ran, "{line}: {}", session.finish());
        session.send_line("typed");
        let read = session.wait_until(WAIT, |t| printed(t, "peer:typed") && t.contains("name? "));
        assert!(read, "{line}: {}", session.finish());
        session.send_line("ada");
        let answered = session.wait_until(WAIT, |t| printed(t, "asked:ada"));
        let text = session.finish();
        assert!(answered, "{line}: {text}");
    }
}
