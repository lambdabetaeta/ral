//! The interactive prompt, driven through a real pty.

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod editor;
mod fzf;
mod lifecycle;
mod termination;

use crate::common::pty::PtySession;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(15);
const PROMPT: &str = "P> ";

fn session(dir: &TempDir, cols: usize, rc: &str) -> PtySession {
    std::fs::create_dir_all(dir.path().join("ral")).unwrap();
    std::fs::write(dir.path().join("ral/rc"), rc).unwrap();
    // Set the size before rustyline starts, not after its first layout.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "stty cols \"$1\" rows 40; shift; exec \"$@\"", "pty"])
        .arg(cols.to_string())
        .arg(crate::common::ral_bin())
        .args(["-i", "--surface", "readline"])
        .current_dir(dir.path())
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "WezTerm")
        .env("RAL_INTERACTIVE_MODE", "full")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE");
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"FZF_") {
            command.env_remove(name);
        }
    }
    let mut session = PtySession::spawn_command(command).unwrap();
    prompt(&mut session, 1);
    session
}

fn prompt(session: &mut PtySession, count: usize) {
    assert!(
        session.wait_until(WAIT, |text| {
            text.matches("\x1b[?2004h").count() >= count && text.contains(PROMPT)
        }),
        "readline did not reach prompt {count}: {:?}",
        session.text()
    );
}

fn send(session: &mut PtySession, text: &str) {
    for byte in text.bytes() {
        session.send_byte(byte).unwrap();
    }
}

fn paste(session: &mut PtySession, text: &str) {
    send(session, &format!("\x1b[200~{text}\x1b[201~"));
    assert!(
        session.wait_until(WAIT, |output| {
            ral_core::io::ansi::strip(output)
                .replace("\r\n", "\n")
                .contains(text)
        }),
        "paste was not drawn: {:?}",
        session.text()
    );
}
