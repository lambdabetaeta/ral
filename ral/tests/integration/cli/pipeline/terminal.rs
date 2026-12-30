//! Foreground handoff and Ctrl-C through a pty: the pipeline's group owns the
//! terminal, and the key pressed on it is the run's.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use super::{probe, report, tagged};
use crate::common::pty::PtySession;
use crate::common::{heeding_signals, mkfifo, output, ral_command};
use std::io::Write;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod confined;

const WAIT: Duration = Duration::from_secs(8);
const CTRL_C: u8 = 0x03;
const CTRL_BACKSLASH: u8 = 0x1c;
const CTRL_Z: u8 = 0x1a;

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

/// `line`, run in `dir` at a prompt and as a script, each on a terminal of its own.
fn at_a_prompt_and_in_a_script(dir: &Path, line: &str, check: impl Fn(PtySession, bool)) {
    let mut prompt = ral_command();
    prompt
        .args(["-i", "--norc"])
        .current_dir(dir)
        .env("RAL_INTERACTIVE_MODE", "minimal");
    let mut prompt = PtySession::spawn_command(prompt);
    prompt.send_line(line);
    check(prompt, true);
    check(under_sh(dir, r#"exec "$0" "$1""#, line), false);
}

/// The terminal is ral's again, as it was, and the line has ended.
fn returned(session: &mut PtySession, interactive: bool) -> bool {
    use rustix::termios::LocalModes;
    let ended = if interactive {
        prompted_again(session) && session.foreground_pgid() == Some(session.pid())
    } else {
        session.wait_for_exit(WAIT).success()
    };
    let cooked = LocalModes::ECHO | LocalModes::ICANON;
    ended && session.termios().local_modes.contains(cooked)
}

/// A command may read the terminal, by its stdin or by name, though its output
/// is redirected or captured, and even if it dies with the modes changed.
#[test]
fn a_command_reads_the_terminal_wherever_its_output_goes() {
    const ASK: &str = r#"stty -echo </dev/tty; printf up >/dev/tty
        IFS= read -r x </dev/tty; echo "got:$x""#;
    const PICK: &str = r#"stty raw -echo </dev/tty; printf up >/dev/tty
        x=$(dd bs=1 count=1 </dev/tty 2>/dev/null); [ "$x" = ! ] && kill -SEGV $$; echo "got:$x""#;
    for (line, keys, got) in [
        ("cat > got", "typed\r\x04", "typed\n"),
        ("sh ask > got", "typed\r", "got:typed\n"),
        ("let x = !{sh ask}; echo $x > got", "typed\r", "got:typed\n"),
        ("let x = !{sh pick}; echo $x > got", "k", "got:k\n"),
        ("^true | sh pick > got", "k", "got:k\n"),
        (
            "let x = !{^true | sh pick | cat}; echo $x > got",
            "k",
            "got:k\n",
        ),
        ("attempt { let x = !{sh pick} }; echo on > got", "!", "on\n"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ask"), ASK).unwrap();
        std::fs::write(dir.path().join("pick"), PICK).unwrap();
        at_a_prompt_and_in_a_script(dir.path(), line, |mut session, interactive| {
            if line.starts_with("cat") {
                session.wait_for_lent_terminal(WAIT);
            } else {
                let up = session.wait_until(WAIT, |t| t.contains("up"));
                assert!(up, "{line}, {interactive}: {}", session.text());
            }
            session.send(keys);
            let returned = returned(&mut session, interactive);
            let text = session.finish();
            assert!(returned, "{line}, {interactive}: {text}");
            let file = dir.path().join("got");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), got, "{line}");
            std::fs::remove_file(file).unwrap();
        });
    }
}

/// Ctrl-Z leaves a captured command running, and ral waiting for it.
#[test]
fn a_captured_command_outlives_ctrl_z() {
    let dir = tempfile::tempdir().unwrap();
    let line = "let x = !{sh -c #'echo up$((6*7)) >&2; IFS= read -r x; echo $x'#}; echo $x > got";
    at_a_prompt_and_in_a_script(dir.path(), line, |mut session, interactive| {
        let up = session.wait_until(WAIT, |t| t.contains("up42"));
        assert!(up, "{}", session.text());
        session.send([CTRL_Z]);
        session.send_line("typed");
        let returned = returned(&mut session, interactive);
        let got = std::fs::read_to_string(dir.path().join("got")).unwrap_or_default();
        assert!(returned && got == "typed\n", "{got}: {}", session.finish());
    });
}

/// A redirected command's stderr stays the terminal, and what it leaves
/// running with that stderr holds nobody up.
#[test]
fn a_redirected_commands_stderr_is_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("gate");
    mkfifo(&gate);
    let line = "sh -c #'test -t 2 && echo tty$((6*7)) >&2; (read x < gate) & '# > got";
    at_a_prompt_and_in_a_script(dir.path(), line, |mut session, interactive| {
        let returned = returned(&mut session, interactive);
        std::fs::write(&gate, "\n").unwrap();
        let text = session.finish();
        assert!(returned && text.contains("tty42"), "{text}");
    });
}

/// The rc shares ral's terminal, so its terminal mode changes persist.
#[test]
fn an_rcs_commands_have_the_terminal() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("ral")).unwrap();
    let rc = "stty -ixon\nsh -c #'IFS= read -r x </dev/tty; echo \"got:$x\"'#\n\
        return [umask: `inherit, limits: [open-files: `inherit, core-bytes: `inherit, stack-bytes: `inherit], \
        env: [:], prompt: `inherit, handlers: [:], edit-mode: emacs, bell: false, editor: readline, \
        recursion-limit: `inherit, startup: `inherit, theme: [value-prefix: `inherit, value-color: `inherit]]";
    std::fs::write(home.path().join("ral/rc"), rc).unwrap();
    let mut ral = ral_command();
    ral.arg("-i")
        .env("XDG_CONFIG_HOME", home.path())
        .env("XDG_STATE_HOME", home.path())
        .env("RAL_INTERACTIVE_MODE", "minimal");
    let mut session = PtySession::spawn_command(ral);
    session.send_line("typed");
    let got = session.wait_until(WAIT, |t| printed(t, "got:typed") && t.contains("❯"));
    let ixon = session
        .termios()
        .input_modes
        .contains(rustix::termios::InputModes::IXON);
    let text = session.finish();
    assert!(got && !ixon, "{text}");
}

/// The key pressed on a lent terminal is the run's: `attempt` cannot swallow
/// it, the line stops, and the session lives on.
#[test]
fn a_key_on_a_lent_terminal_stops_the_line_and_not_the_shell() {
    for (job, key) in [
        ("sleep 30", CTRL_C),
        ("sleep 30", CTRL_BACKSLASH),
        ("sleep 30 > /dev/null", CTRL_BACKSLASH),
        ("let x = !{sleep 30}", CTRL_C),
        ("let x = !{sleep 30}", CTRL_BACKSLASH),
        ("sleep 30 | cat", CTRL_C),
        // The group's only process is the anchor, which must hear the key.
        (
            "!{ let go = { |n| echo tick; go $n }; go 0 } | !{ from-lines; return () }",
            CTRL_C,
        ),
        // The verdict is the earlier stage's, yet the frame is struck.
        ("sh -c #'exit 3'# | sleep 30", CTRL_C),
        // Every stage exits 0: only the pipeline's key watcher sees the interrupt.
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

/// The key ends the last stage at once, but not what the first one left, which
/// ignores SIGINT as `sh` has its background jobs do: the teardown still kills it.
#[test]
fn a_key_on_a_pipeline_kills_what_its_stages_left() {
    for key in [CTRL_C, CTRL_BACKSLASH] {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let mut session = PtySession::spawn();
        session.send_line(&format!(
            "sh -c #'sleep 60 & echo $! > \"{}\"'# | cat",
            left.display()
        ));
        let pid = || std::fs::read_to_string(&left).ok()?.trim().parse().ok();
        assert!(session.poll_until(WAIT, |_| pid().is_some()));
        let pid = pid().unwrap();
        session.send([key]);
        let ended = prompted_again(&mut session);
        // SAFETY: only asks; init reaps what is left behind.
        let dead = session.poll_until(Duration::from_secs(2), |_| unsafe {
            libc::kill(pid, 0) != 0
        });
        unsafe { libc::kill(pid, libc::SIGKILL) };
        assert!(ended && dead, "key {key}, {dead}: {}", session.finish());
    }
}

/// A key ends a script with the captured command it was pressed on.
#[test]
fn a_key_on_a_scripts_captured_command_ends_the_script() {
    for (key, status) in [(CTRL_C, 130), (CTRL_BACKSLASH, 131)] {
        let dir = tempfile::tempdir().unwrap();
        let script = "attempt { let x = !{sh -c #'echo up >&2; exec sleep 30'#} }; echo on";
        let mut session = under_sh(dir.path(), r#"exec "$0" "$1""#, script);
        let up = session.wait_until(WAIT, |t| printed(t, "up"));
        assert!(up, "{}", session.text());
        session.send([key]);
        let ended = session.wait_for_exit(WAIT);
        let text = session.finish();
        assert_eq!(ended.code(), Some(status), "{text}");
        assert!(!printed(&text, "on"), "{text}");
    }
}

/// A confined command reads the terminal, and a key ends its job alone: the
/// shell and an unrelated worker live, though ral itself takes Ctrl-\\ as its end.
#[test]
fn a_key_on_a_confined_commands_terminal_spares_the_shell_and_a_worker() {
    let _proof = ral_core::require_confinement!();
    const JOB: &str = "grant [allow: [read: [`absolute '/']]] { \
        sh -c #'stty -echo; read x; echo got$x >&2; exec sleep 30'# }";
    for (job, key) in [
        (JOB.to_owned(), CTRL_C),
        (JOB.to_owned(), CTRL_BACKSLASH),
        (format!("let x = !{{ {JOB} }}"), CTRL_BACKSLASH),
    ] {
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
             attempt {{ {job} }}; echo $[1234*2]",
            gate.display(),
            marker.display()
        ));
        session.wait_for_carried_keys(WAIT);
        session.send_line("typed");
        let read = session.wait_until(WAIT, |t| t.contains("gottyped"));
        assert!(read, "{job}, {key}: {}", session.finish());
        session.send([key]);
        let ended = returned(&mut session, true);
        session.send_line("echo $[2*3]");
        let lives = session.wait_until(WAIT, |t| printed(t, "6"));
        open.write_all(b"go\n").unwrap();
        let spared = session.poll_until(WAIT, |_| marker.exists());
        let text = session.finish();
        assert!(ended && lives && spared, "{job}, {key}: {text}");
        assert!(!printed(&text, "2468"), "{job}, {key}: ran on: {text}");
    }
}

/// A confined command rules its own terminal, and opens none by a device's name.
#[test]
fn a_confined_command_opens_no_terminal_by_name() {
    let _proof = ral_core::require_confinement!();
    const PROBE: &str = r#"
        use POSIX qw(tcgetpgrp tcsetpgrp);
        my $modes = POSIX::Termios->new;
        my @can = (
            $modes->getattr(0) && $modes->setattr(0),
            tcgetpgrp(0) > 0,
            tcsetpgrp(0, getpgrp),
            open(my $named, "<", $ARGV[0]),
        );
        print "can:", (map { $_ ? "y" : "n" } @can), "\n";
        print "read:", scalar <STDIN>;
    "#;
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe.pl");
    std::fs::write(&probe, PROBE).unwrap();
    for (confined, can) in [(false, "can:yyyy"), (true, "can:yyyn")] {
        let mut session = PtySession::spawn();
        let job = format!("^perl '{}' '{}'", probe.display(), session.name());
        session.send_line(&if confined {
            format!("grant [allow: [read: [`absolute '/']]] {{ {job} }}")
        } else {
            job
        });
        let told = session.wait_until(WAIT, |t| printed(t, can));
        session.send_line("typed");
        let read = session.wait_until(WAIT, |t| printed(t, "read:typed"));
        assert!(told && read, "{can}: {}", session.finish());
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
    // The key ends a `read` it finds waiting; one it only just preceded is caught at the line.
    session.send_line("");
    let ran_on = session.wait_until(WAIT, |t| {
        t.contains("caught42") && t.contains("alive42") && printed(t, "2468")
    });
    assert!(ran_on, "{}", session.finish());
}

/// Ctrl-C on a captured command reaches its group alone: a worker spawned
/// beforehand runs on to its end.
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
    heeding_signals(&mut sh);
    PtySession::spawn_command(sh)
}

/// A shell that takes the terminal during a loan keeps it when the loan ends and
/// later commands run: for its next job, if ral has stopped, and for itself, if
/// what it waited for has died.
#[test]
fn a_loan_that_ends_behind_a_shell_leaves_it_the_terminal() {
    use rustix::termios::LocalModes;
    let ral = ral_command().get_program().to_str().unwrap().to_owned();
    for (line, stops) in [
        (format!("'{ral}' script.ral"), true),
        (format!("sh -c \"'{ral}' script.ral; :\""), false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = under_sh(
            dir.path(),
            "PS1=idle exec bash --norc --noprofile -i",
            "sh -c #'echo $PPID > ral; echo up$((6*7)); until [ -e go ]; do sleep 0.02; done'#\n\
             sh -c #'echo next$((6*7)); exec sleep 0.3'#\n\
             sh -c #'exec sleep 0.3'#\n\
             ^touch over",
        );
        shell.send_line(&line);
        let up = shell.wait_until(WAIT, |t| t.contains("up42"));
        assert!(up, "{}", shell.text());
        assert_ne!(shell.foreground_pgid(), Some(shell.pid()));
        let ral = std::fs::read_to_string(dir.path().join("ral")).unwrap();
        // SAFETY: the test's own job, which its first process leads.
        unsafe {
            let job = libc::getpgid(ral.trim().parse().unwrap());
            libc::kill(
                if stops { -job } else { job },
                if stops { libc::SIGSTOP } else { libc::SIGKILL },
            );
        }
        let told = if stops { "Stopped" } else { "Killed" };
        let told = shell.wait_until(WAIT, |t| t.contains(told));
        assert!(told, "{}", shell.text());
        shell.send_line(if stops {
            "bg; sh -c 'stty -icanon; echo behind$((6*7)); exec sleep 5'"
        } else {
            "echo behind$((6*7))"
        });
        let behind = shell.wait_until(WAIT, |t| t.contains("behind42"));
        assert!(behind, "{}", shell.text());
        let front = shell.foreground_pgid();
        assert_eq!(front == Some(shell.pid()), !stops);
        // The job's modes or the line editor's, which ral's own would undo.
        let held = |shell: &PtySession| {
            shell.foreground_pgid() == front
                && !shell.termios().local_modes.contains(LocalModes::ICANON)
        };
        assert!(shell.poll_until(WAIT, held), "{}", shell.text());
        std::fs::write(dir.path().join("go"), "").unwrap();
        let over = || dir.path().join("over").exists();
        shell.poll_until(WAIT, |shell| !held(shell) || over());
        let kept = held(&shell) && over();
        let text = shell.finish();
        assert!(kept && text.contains("next42"), "{text}");
    }
}

/// ral, stopped at its prompt and left in the background, waits there: the
/// shell above keeps the terminal, and `fg` gives ral a line. A ral that a script
/// started waits in the script's group, which is all that the shell knows.
#[test]
fn a_prompt_in_the_background_waits_for_the_foreground() {
    let ral = ral_command().get_program().to_str().unwrap().to_owned();
    for (mode, how) in [
        ("minimal", "exec"),
        ("minimal", ""),
        ("full", "exec"),
        ("full", ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = under_sh(dir.path(), "PS1=idle exec bash --norc --noprofile -i", "");
        shell.send_line(&format!(
            "TERM=xterm RAL_INTERACTIVE_MODE={mode} \
             sh -c 'echo $$ > job; {how} \"{ral}\" -i --norc; :'"
        ));
        let up = shell.wait_until(WAIT, |t| t.contains('❯'));
        assert!(up, "{mode}, {how}: {}", shell.text());
        let job = std::fs::read_to_string(dir.path().join("job")).unwrap();
        let job: libc::pid_t = job.trim().parse().unwrap();
        assert_eq!(shell.foreground_pgid() == Some(job), how == "exec");
        // SAFETY: the test's own job.
        unsafe { libc::kill(-job, libc::SIGSTOP) };
        let stopped = shell.wait_until(WAIT, |t| t.contains("Stopped"));
        assert!(stopped, "{mode}, {how}: {}", shell.text());
        shell.send_line("bg");
        // What is typed for the shell wakes ral's read too, which stops ral
        // again unless the shell was quicker to take it.
        let waits = (0..40).any(|_| {
            shell.send_line(":");
            shell.wait_until(Duration::from_millis(200), |t| {
                t.matches("Stopped").count() >= 2
            })
        });
        assert!(waits, "{mode}, {how}: {}", shell.text());
        shell.send_line("echo behind$((6*7))");
        let works = shell.wait_until(WAIT, |t| t.contains("behind42"));
        assert!(works, "{mode}, {how}: {}", shell.text());
        let prompts = shell.text().matches('❯').count();
        shell.send_line("fg");
        let drawn = shell.wait_until(WAIT, |t| t.matches('❯').count() > prompts);
        assert!(drawn, "{mode}, {how}: {}", shell.text());
        shell.send_line("echo in-front");
        let took = shell.wait_until(WAIT, |t| printed(t, "in-front"));
        let text = shell.finish();
        assert!(took, "{mode}, {how}: {text}");
    }
}

/// No shell has taken the terminal where a command leaves a group of its own in
/// front, nor where ral is stopped and continued unseen: ral has it again.
#[test]
fn a_terminal_that_no_shell_took_is_rals_again() {
    const LEAVE: &str = r#"use POSIX qw(setpgid tcsetpgrp); $SIG{TTOU} = "IGNORE";
        my $job = fork; if (!$job) { setpgid(0, 0); sleep 5; exit }
        setpgid($job, $job); tcsetpgrp(0, $job) or die; print "up", 6 * 7, "\n";"#;
    const WAITS: &str =
        "sh -c #'stty -echo; echo up$((6*7)); until [ -e go ]; do sleep 0.02; done'#";
    for (line, stopped) in [
        ("^perl leave.pl", false),
        (WAITS, true),
        (&format!("{WAITS} | ^cat"), true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("leave.pl"), LEAVE).unwrap();
        at_a_prompt_and_in_a_script(dir.path(), line, |mut session, interactive| {
            let up = session.wait_until(WAIT, |t| t.contains("up42"));
            assert!(up, "{line}: {}", session.text());
            if stopped {
                use rustix::process::{WaitId, WaitIdOptions, waitid};
                session.signal(libc::SIGSTOP);
                let ral = rustix::process::Pid::from_raw(session.pid()).unwrap();
                rustix::io::retry_on_intr(|| waitid(WaitId::Pid(ral), WaitIdOptions::STOPPED))
                    .unwrap();
                session.signal(libc::SIGCONT);
            }
            std::fs::write(dir.path().join("go"), "").unwrap();
            let returned = returned(&mut session, interactive);
            assert!(returned, "{line}, {interactive}: {}", session.finish());
            let _ = std::fs::remove_file(dir.path().join("go"));
        });
    }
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
/// refuses to ask, and runs to its end.  A stage that reads the terminal by name
/// is refused the open, not stopped and resumed for ever.
#[test]
fn a_ral_outside_the_foreground_lends_nothing() {
    const SCRIPT: &str = "sh -c #'true 3</dev/tty && echo reached || echo apart'#\n\
        ^echo piped | sh -c #'cat; head -c1 /dev/tty 2>/dev/null || echo withheld'#\n\
        try { let a = !{ask \"name? \"}; echo $a } { |e| echo $e[message] }\n\
        echo done";
    const REFUSED: &str = "this run may not use the terminal";

    let dir = tempfile::tempdir().unwrap();
    let mut session = under_sh(dir.path(), r#"set -m; "$0" "$1" < "$2" & wait"#, SCRIPT);
    let done = session.wait_until(WAIT, |t| printed(t, "done"));
    let text = session.finish();
    let refused = ["apart", "piped", "withheld", REFUSED]
        .iter()
        .all(|line| printed(&text, line));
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
        (
            0,
            format!("apart\npiped\nwithheld\n{REFUSED}\ndone\n").as_str()
        ),
        "no terminal: {out:?}"
    );
}

/// ral's own output in a file is no peer's business: its script's captured
/// commands are lent the terminal, whatever stdin is.
#[test]
fn a_script_writing_to_a_file_lends_the_terminal() {
    for line in [r#"exec "$0" "$1" >out"#, r#"exec "$0" "$1" < "$2" >out"#] {
        let dir = tempfile::tempdir().unwrap();
        let script = "let x = !{sh -c #'echo up >/dev/tty; IFS= read -r x </dev/tty; echo got:$x'#}\n\
             echo $x";
        let mut session = under_sh(dir.path(), line, script);
        let up = session.wait_until(WAIT, |t| printed(t, "up"));
        assert!(up, "{line}: {}", session.finish());
        session.send_line("typed");
        let status = session.wait_for_exit(WAIT);
        let out = std::fs::read_to_string(dir.path().join("out")).unwrap();
        assert!(status.success() && out == "got:typed\n", "{line}: {out}");
    }
}

/// In `peer | ral script` and `ral script < data | peer`, `peer` shares ral's
/// group: a loan would put it in the background, and its read of the terminal
/// would fail. `ask` lends nothing, and is answered. In `ral script | peer`, and
/// if only stderr goes to `peer`, that holds for a captured command alone.
#[test]
fn a_ral_sharing_its_group_leaves_the_terminal_to_its_peer() {
    const PEER: &str = r#": < up; echo up >/dev/tty; IFS= read -r x </dev/tty
        echo "peer:$x" >/dev/tty; : > read"#;
    // Were it lent the terminal, it would open `up` only once it held it.
    const EXTERNAL: &str = "sh -c #'if true 3</dev/tty; then until [ $(ps -o tpgid= -p $$) -eq $$ ]; do :; done; fi 2>/dev/null\n\
        : > up; : < read'#";
    let captured = format!("let x = !{{ {EXTERNAL} }}");
    // Job control, as at a prompt: ral, the first of the pipeline, leads it.
    let first = r#"set -m; "$0" "$1""#;
    for (line, external) in [
        (format!(r#"{{ {PEER}; }} | "$0" "$1""#), EXTERNAL),
        (format!(r#"{{ {PEER}; }} | "$0" "$1""#), &captured),
        (
            format!(r#"{first} < "$2" | {{ {PEER}; cat >/dev/tty; }}"#),
            EXTERNAL,
        ),
        (format!("{first} | {{ {PEER}; cat >/dev/tty; }}"), &captured),
        (
            format!("{first} 2>&1 >out | {{ {PEER}; cat >/dev/tty; }}"),
            &captured,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        mkfifo(&dir.path().join("up"));
        mkfifo(&dir.path().join("read"));
        let script =
            format!("{external}\nlet answer = !{{ask \"name? \"}}\nwarn \"asked:$answer\"");
        let mut session = under_sh(dir.path(), &line, &script);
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
