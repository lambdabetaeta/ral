//! What ends a read at the prompt, and which editor reads.

use super::{WAIT, paste, session};
use crate::common::plugins_ral;
use crate::common::pty::PtySession;
use crate::common::ral_command;
use ral_core::test_helper::{plugins_source, rc_source};
use rustix::termios::LocalModes;
use tempfile::TempDir;

#[track_caller]
fn shows(session: &mut PtySession, wanted: &str) {
    let seen = session.wait_until(WAIT, |text| text.contains(wanted));
    assert!(seen, "no {wanted:?}: {:?}", session.text());
}

#[test]
fn closing_the_terminal_ends_the_session_as_a_hangup_does() {
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    for (typed, tabbed) in [("", false), ("echo typed", false), ("cat al", true)] {
        let dir = TempDir::new().unwrap();
        for name in ["alpha", "alter"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let mut session = session(&dir, 80, &rc);
        if !typed.is_empty() {
            paste(&mut session, typed);
        }
        if tabbed {
            session.send("\t\t");
            shows(&mut session, "alter");
        }
        session.hang_up();
        let code = session.wait_for_exit(WAIT).code();
        assert_eq!(code, Some(143), "{typed:?}, tabbed: {tabbed}");
    }
}

/// The hook is still running when the signal arrives, and the search that it
/// ran under then waits for a key again.
#[test]
fn a_termination_during_a_hook_under_reverse_search_ends_the_session() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("ral")).unwrap();
    std::fs::write(dir.path().join("ral/history"), "\necho remembered").unwrap();
    let plugin = "[[name: p, adds: [`buffer-change { |_| \
                  to-string ran > ran; sleep 0.08; [] }]]]";
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    plugins_ral(dir.path(), &plugins_source(plugin));
    let mut session = session(&dir, 80, &rc);
    session.send("\x12r");
    let ran = dir.path().join("ran");
    let hooked = session.poll_until(WAIT, |_| ran.exists());
    assert!(hooked, "the hook never ran: {:?}", session.text());
    session.signal(libc::SIGTERM);
    assert_eq!(session.wait_for_exit(WAIT).code(), Some(143));
}

#[test]
fn a_dumb_terminal_is_read_by_the_line_mode_without_a_word_or_an_escape() {
    let dir = TempDir::new().unwrap();
    let mut command = ral_command();
    command
        .args(["-i", "--norc", "--surface", "readline"])
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("TERM", "dumb")
        .env_remove("RAL_INTERACTIVE_MODE");
    let mut session = PtySession::spawn_command(command);
    shows(&mut session, "❯");
    assert!(session.termios().local_modes.contains(LocalModes::ICANON));
    session.send_line("exit 0");
    assert_eq!(session.wait_for_exit(WAIT).code(), Some(0));
    let text = session.finish();
    assert!(!text.contains('\x1b'), "{text:?}");
    assert!(!text.contains("warning"), "{text:?}");
}
