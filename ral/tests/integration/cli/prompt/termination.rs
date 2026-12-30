//! Terminating the interactive prompt: history is saved and the terminal
//! handed back on SIGTERM and Ctrl-C, whatever the input editor.

use super::WAIT;
use crate::common::pty::PtySession;
use crate::common::{output, plugins_ral, ral_command, wait_with_timeout};
use ral_core::test_helper::{eventually, plugins_source, rc_source};
use rustix::termios::LocalModes;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;

fn command(dir: &TempDir, editor: &str) -> Command {
    let mut cmd = ral_command();
    cmd.args(["-i", "--editor", editor])
        .current_dir(dir.path())
        .env("TERM", "xterm-256color")
        .env("RAL_INTERACTIVE_MODE", "full")
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path());
    cmd
}

/// A REPL on `editor` at its first prompt.
fn session(dir: &TempDir, editor: &str) -> PtySession {
    let mut session = PtySession::spawn_command(command(dir, editor));
    prompt(&mut session, 1);
    // The line editor takes the terminal out of its line mode.
    assert_eq!(
        session.termios().local_modes.contains(LocalModes::ICANON),
        editor == "minimal"
    );
    session
}

fn prompt(session: &mut PtySession, count: usize) {
    let back = session.wait_until(WAIT, |text| {
        let edited = text.matches("\x1b[?2004h").count();
        let drawn = text.matches('❯').count();
        (if edited > 0 {
            edited.min(count * drawn)
        } else {
            drawn
        }) >= count
    });
    assert!(back, "no prompt {count}: {}", session.text());
}

fn type_line(session: &mut PtySession, editor: &str, line: &str) {
    if editor == "readline" {
        super::paste(session, line);
        session.send("\r");
    } else {
        session.send_line(line);
    }
}

fn exit_code(session: &mut PtySession) -> Option<i32> {
    session.wait_for_exit(WAIT).code()
}

#[test]
fn idle_termination_saves_history() {
    for (editor, signal, code) in [
        ("minimal", libc::SIGTERM, 143),
        ("minimal", libc::SIGQUIT, 131),
        ("readline", libc::SIGHUP, 143),
        ("readline", libc::SIGQUIT, 131),
    ] {
        let dir = TempDir::new().unwrap();
        let mut session = session(&dir, editor);
        type_line(&mut session, editor, "echo remembered");
        prompt(&mut session, 2);
        session.signal(signal);
        assert_eq!(exit_code(&mut session), Some(code), "{editor}, {signal}");
        let history = std::fs::read_to_string(dir.path().join("ral/history")).unwrap();
        assert!(history.contains("echo remembered"), "{editor}: {history}");
    }
}

/// A line is in the file before it has run, after a longer history than
/// rustyline would keep, and the next session recalls it.
#[test]
fn a_killed_session_keeps_its_history() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("ral/history");
    let old = format!("#V2\n{}", "echo old\n".repeat(1000));
    std::fs::create_dir(dir.path().join("ral")).unwrap();
    std::fs::write(&file, &old).unwrap();
    let mut killed = session(&dir, "readline");
    type_line(&mut killed, "readline", "sleep 5");
    // The terminal must be read meanwhile: on macOS leaving raw mode waits for it.
    let entered = killed.poll_until(WAIT, |_| {
        std::fs::read_to_string(&file).unwrap() == format!("{old}\nsleep 5")
    });
    killed.signal(libc::SIGKILL);
    assert!(entered, "{}", killed.text());
    let mut next = session(&dir, "readline");
    next.send("\x1b[A");
    assert!(next.wait_until(WAIT, |text| text.contains("sleep 5")));
}

#[test]
fn termination_survives_an_inherited_sigint_mask() {
    for editor in ["minimal", "readline"] {
        let dir = TempDir::new().unwrap();
        let mut cmd = command(&dir, editor);
        unsafe {
            cmd.pre_exec(|| {
                let mut set = std::mem::zeroed();
                libc::sigemptyset(&raw mut set);
                libc::sigaddset(&raw mut set, libc::SIGINT);
                match libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut()) {
                    0 => Ok(()),
                    error => Err(std::io::Error::from_raw_os_error(error)),
                }
            });
        }
        let mut session = PtySession::spawn_command(cmd);
        prompt(&mut session, 1);
        session.signal(libc::SIGTERM);
        assert_eq!(exit_code(&mut session), Some(143), "{editor}");
    }
}

/// Input that leaves the line editor waiting for more: a paste, a quoted
/// insert, half a character.
#[test]
fn termination_interrupts_unfinished_editor_input() {
    for input in [b"\x1b[200~unfinished paste".as_slice(), b"\x16", b"\xc3"] {
        let dir = TempDir::new().unwrap();
        let mut session = session(&dir, "readline");
        // The terminal echoes nothing of an unfinished input: once the line is
        // drawn the editor has read past it, and reads the rest at once.
        super::paste(&mut session, "drawn");
        session.send(input);
        std::thread::sleep(Duration::from_millis(20));
        session.signal(libc::SIGTERM);
        assert_eq!(exit_code(&mut session), Some(143), "{input:?}");
    }
}

#[test]
fn minimal_continuation_can_be_terminated() {
    let dir = TempDir::new().unwrap();
    let mut session = session(&dir, "minimal");
    session.send_line("echo 'unfinished");
    let continued = session.wait_until(WAIT, |text| text.contains("> "));
    assert!(continued, "{}", session.text());
    session.send([0xc3]);
    session.signal(libc::SIGQUIT);
    assert_eq!(exit_code(&mut session), Some(131));
    assert!(!session.finish().contains("invalid utf-8"));
}

/// Give the session at `dir` one plugin, with the `pre-exec` hooks `hooks`.
fn hook(dir: &TempDir, hooks: &[&str]) {
    let adds: Vec<_> = (hooks.iter())
        .map(|hook| format!("`pre-exec {{ |ev| {hook}; return $ev[src] }}"))
        .collect();
    let plugins = format!("[[name: p, adds: [{}]]]", adds.join(", "));
    plugins_ral(dir.path(), &plugins_source(&plugins));
    std::fs::write(dir.path().join("ral/rc"), rc_source(&[])).unwrap();
}

#[test]
fn a_ctrl_c_during_a_pre_exec_hook_ends_the_line() {
    for editor in ["minimal", "readline"] {
        let dir = TempDir::new().unwrap();
        let first = "/usr/bin/touch first; /bin/sleep 30";
        hook(&dir, &[first, "/usr/bin/touch second"]);
        let mut hooked = session(&dir, editor);
        type_line(&mut hooked, editor, "/usr/bin/touch MARK");
        let up = hooked.poll_until(WAIT, |_| dir.path().join("first").exists());
        assert!(up, "{editor}: {}", hooked.text());
        hooked.send([3]);
        prompt(&mut hooked, 2);
        for never in ["second", "MARK"] {
            assert!(!dir.path().join(never).exists(), "{editor}: {never}");
        }

        // A hook's pipeline has no terminal, so its read of one fails and ends.
        let dir = TempDir::new().unwrap();
        hook(&dir, &["/bin/cat /dev/tty | /bin/cat"]);
        let mut unkeyed = session(&dir, editor);
        type_line(&mut unkeyed, editor, "echo typed");
        prompt(&mut unkeyed, 2);
    }
}

#[test]
fn ctrl_c_still_leaves_the_session_usable() {
    let dir = TempDir::new().unwrap();
    let mut session = session(&dir, "readline");
    session.send([3]);
    prompt(&mut session, 2);
    type_line(&mut session, "readline", "exit 7");
    assert_eq!(exit_code(&mut session), Some(7));
}

#[test]
fn minimal_ctrl_c_abandons_primary_and_continuation_without_enter() {
    for draft in ["", "echo abandoned", "echo abandoned; {\necho abandoned"] {
        let dir = TempDir::new().unwrap();
        let mut session = session(&dir, "minimal");
        session.send(draft);
        if draft.contains('\n') {
            assert!(session.wait_until(WAIT, |text| text.contains("> ")));
        }
        session.send([3]);
        // No Enter: this also races the prompt's flush against read entry.
        prompt(&mut session, 2);
        session.send_line("echo fresh");
        prompt(&mut session, 3);
        let text = session.text();
        assert_eq!(
            text.lines().filter(|line| *line == "fresh").count(),
            1,
            "{text}"
        );
        assert!(!text.lines().any(|line| line == "abandoned"), "{text}");
        session.send([4]);
        assert_eq!(exit_code(&mut session), Some(0));
    }
}

/// What is typed after a Ctrl-C belongs to the next prompt, however soon.
#[test]
fn minimal_ctrl_c_leaves_the_line_that_follows() {
    let dir = TempDir::new().unwrap();
    let mut session = session(&dir, "minimal");
    session.send("abandoned\x03exit 7\n");
    assert_eq!(exit_code(&mut session), Some(7), "{}", session.text());
}

#[test]
fn minimal_eof_executes_a_final_unterminated_line_once() {
    let dir = TempDir::new().unwrap();
    let out = output(&mut command(&dir, "minimal"), "echo final-line");
    assert_eq!(out.status, 0, "{out:?}");
    assert_eq!(out.stdout.matches("final-line").count(), 1, "{out:?}");
}

/// Spawn `editor` on `stdin`, whose other end `input` writes a line to, and
/// wait until that line has run: ral then reads for the next.
fn reading(dir: &TempDir, editor: &str, stdin: Stdio, mut input: impl Write) -> Child {
    let mut child = command(dir, editor)
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let marker = dir.path().join("ready");
    writeln!(input, "echo ready > '{}'", marker.display()).unwrap();
    if eventually(WAIT, || marker.exists().then_some(())).is_none() {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("{editor}: the first line never ran");
    }
    child
}

fn terminate(child: Child) {
    unsafe { libc::kill(child.id().cast_signed(), libc::SIGTERM) };
    let out = wait_with_timeout(child, WAIT).expect("ral wanted more input to end");
    assert_eq!(out.status, 143);
}

/// The descriptor is the parent's too, whose reads its flags would change.
#[test]
fn minimal_input_preserves_the_parents_descriptor_flags() {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    for nonblocking in [false, true] {
        let dir = TempDir::new().unwrap();
        let (read, write) = ral_core::process::cloexec_pipe().unwrap();
        if nonblocking {
            fcntl_setfl(&read, fcntl_getfl(&read).unwrap() | OFlags::NONBLOCK).unwrap();
        }
        let flags = fcntl_getfl(&read).unwrap();
        let stdin = read.try_clone().unwrap().into();
        let child = reading(&dir, "minimal", stdin, &write);
        // While it waits for the next line, as after it has ended.
        let changed = eventually(Duration::from_millis(50), || {
            (fcntl_getfl(&read).unwrap() != flags).then_some(())
        });
        assert!(changed.is_none(), "changed while reading");
        terminate(child);
        assert_eq!(fcntl_getfl(&read).unwrap(), flags);
    }
}

#[test]
fn piped_input_can_be_terminated_without_eof() {
    let dir = TempDir::new().unwrap();
    let (read, write) = ral_core::process::cloexec_pipe().unwrap();
    terminate(reading(&dir, "readline", read.into(), &write));
}

#[test]
fn termination_restores_modes_and_hands_the_terminal_back() {
    for editor in ["minimal", "readline"] {
        let dir = TempDir::new().unwrap();
        let mut parent = Command::new("/bin/sh");
        parent
            .args([
                "-c",
                r#"
            exec 3<&0
            "$@" <&3 &
            ral_pid=$!
            printf 'ral-pid:%s\n' "$ral_pid"
            wait "$ral_pid"
            status=$?
            printf 'ral-ended\n'
            read acknowledgement
            exit "$status"
        "#,
                "parent",
            ])
            .arg(crate::common::ral_bin())
            .args(["-i", "--norc", "--editor", editor])
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .env("RAL_INTERACTIVE_MODE", "full")
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path());
        let mut session = PtySession::spawn_command(parent);
        prompt(&mut session, 1);
        let pid: i32 = session
            .text()
            .lines()
            .find_map(|line| line.strip_prefix("ral-pid:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            unsafe { libc::kill(pid, libc::SIGTERM) },
            0,
            "{}: {}",
            std::io::Error::last_os_error(),
            session.text()
        );
        assert!(
            session.wait_until(WAIT, |text| text.contains("ral-ended")),
            "{}",
            session.text()
        );
        assert_eq!(session.foreground_pgid(), Some(session.pid()));
        let line_mode = LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG;
        assert!(session.termios().local_modes.contains(line_mode));
        session.send_line("done");
        assert_eq!(exit_code(&mut session), Some(143));
    }
}

#[test]
fn minimal_input_leaves_blocking_reads_for_foreground_commands() {
    let dir = TempDir::new().unwrap();
    let mut session = session(&dir, "minimal");
    session.send_line("/bin/cat");
    session.wait_for_lent_terminal(WAIT);
    session.send_line("foreground-input");
    let copied = session.wait_until(WAIT, |text| text.matches("foreground-input").count() == 2);
    assert!(copied, "{}", session.text());
    session.send([4]);
    prompt(&mut session, 2);
    session.send_line("exit 0");
    assert_eq!(exit_code(&mut session), Some(0));
}
