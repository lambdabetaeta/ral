//! The interactive prompt, driven through a real pty.

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod above;
mod editor;
mod ending;
mod fzf;
mod hidden;
mod lifecycle;
mod next;
mod termination;

use crate::common::pty::PtySession;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(15);
const PROMPT: &str = "P> ";

/// A line-editing REPL under `rc`, at home in `dir` and `cols` wide, at its
/// first prompt.
fn session(dir: &TempDir, cols: usize, rc: &str) -> PtySession {
    session_with(dir, cols, rc, &[])
}

/// [`session`] with `env` set too.
fn session_with(dir: &TempDir, cols: usize, rc: &str, env: &[(&str, &str)]) -> PtySession {
    session_args(dir, cols, rc, env, &[])
}

/// [`session_with`] with `args` too.
fn session_args(
    dir: &TempDir,
    cols: usize,
    rc: &str,
    env: &[(&str, &str)],
    args: &[&str],
) -> PtySession {
    std::fs::create_dir_all(dir.path().join("ral")).unwrap();
    std::fs::write(dir.path().join("ral/rc"), rc).unwrap();
    // Set the size before rustyline starts, not after its first layout.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "stty cols \"$1\" rows 40; shift; exec \"$@\"", "pty"])
        .arg(cols.to_string())
        .arg(crate::common::ral_bin())
        .args(["-i", "--surface", "readline"])
        .args(args)
        .current_dir(dir.path())
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "WezTerm")
        .env("RAL_INTERACTIVE_MODE", "full")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .envs(env.iter().copied());
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"FZF_") {
            command.env_remove(name);
        }
    }
    let mut session = PtySession::spawn_command(command);
    let drawn = session.wait_until(WAIT, |text| text.contains(PROMPT));
    assert!(drawn, "no first prompt: {:?}", session.text());
    session
}

/// Wait for the line editor to take the terminal for the `count`th time.
fn prompt(session: &mut PtySession, count: usize) {
    let back = session.wait_until(WAIT, |text| text.matches("\x1b[?2004h").count() >= count);
    assert!(back, "no prompt {count}: {:?}", session.text());
}

/// Paste `text` and wait until it is drawn.
fn paste(session: &mut PtySession, text: &str) {
    session.send(format!("\x1b[200~{text}\x1b[201~"));
    let drawn = session.wait_until(WAIT, |output| {
        ral_core::io::ansi::strip(output)
            .replace("\r\n", "\n")
            .contains(text)
    });
    assert!(drawn, "{text:?} was not drawn: {:?}", session.text());
}
