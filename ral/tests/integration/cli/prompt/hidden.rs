//! The line editor sends the terminal no character it would act on.

use super::{WAIT, prompt, session, session_with};
use crate::common::plugins_ral;
use crate::common::pty::PtySession;
use ral_core::test_helper::{plugins_source, rc_source};
use tempfile::TempDir;

#[track_caller]
fn shows(session: &mut PtySession, wanted: &str) {
    let seen = session.wait_until(WAIT, |text| text.contains(wanted));
    assert!(seen, "no {wanted:?}: {:?}", session.text());
}

/// The test's ESC is the one before a `Q`, which no control sequence of the
/// editor's begins with.
#[track_caller]
fn unharmed(session: &PtySession) {
    let text = session.text();
    for hidden in ["\x1bQ", "\u{9b}", "\u{202e}"] {
        assert!(!text.contains(hidden), "{hidden:?} was sent: {text:?}");
    }
}

/// Put `line` in the history of a session in `dir`.
fn remember(dir: &TempDir, line: &str) {
    std::fs::create_dir_all(dir.path().join("ral")).unwrap();
    std::fs::write(dir.path().join("ral/history"), format!("\n{line}")).unwrap();
}

#[test]
fn a_name_a_paste_and_a_recalled_line_send_no_hidden_character() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("n\x1bQ\u{9b}R\u{202e}S"), "opened\n").unwrap();
    remember(&dir, "echo r\x1bQs\u{9b}t\u{202e}u");
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    let mut session = session(&dir, 80, &rc);
    prompt(&mut session, 1);

    session.send("\x1b[A");
    shows(&mut session, "echo rQstu");
    session.send([3]);
    prompt(&mut session, 2);

    // rustyline itself drops a pasted ESC, and the key after it.
    session.send("\x1b[200~echo p\x1bQq\u{9b}r\u{202e}s\x1b[201~");
    shows(&mut session, "echo pqrs");
    session.send([3]);
    prompt(&mut session, 3);

    session.send("cat \t");
    shows(&mut session, r"n\u{1B}Q\u{9B}R\u{202E}S");
    session.send("n\t");
    // The completed name is spelled out, and so the cursor stands at its end.
    let line = r#"cat "n\u{1B}Q\u{9B}R\u{202E}S""#;
    shows(&mut session, &format!("{line}\r\x1b[{}C", 3 + line.len()));
    session.send("\r");
    shows(&mut session, "opened\r\n");
    unharmed(&session);
}

#[test]
fn without_colour_no_colour_is_sent_and_hidden_characters_stay_out() {
    let dir = TempDir::new().unwrap();
    remember(&dir, "echo r\x1bQs\u{9b}t\u{202e}u");
    let plugin = "[[name: p, adds: [`buffer-change { |_| \
                  [`ghost 'GHOST', `paint [start: $[0], end: $[4], style: `comment]] }]]]";
    plugins_ral(dir.path(), &plugins_source(plugin));
    let rc = rc_source(&[("prompt", "`set { \"\\e[31mP> \" }")]);
    let mut session = session_with(&dir, 80, &rc, &[("NO_COLOR", "1")]);
    prompt(&mut session, 1);
    session.send("\x1b[A");
    shows(&mut session, "echo rQstu");
    session.send(" v");
    shows(&mut session, "GHOST");
    unharmed(&session);
    // The partial-line marker's reverse video is structure, not colour.
    let text = session.text();
    for csi in text.split("\x1b[").skip(1) {
        let params = csi.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        if params.starts_with('m') {
            let style = &csi[..csi.len() - params.len()];
            assert!(["0", "7"].contains(&style), "style {style:?}: {text:?}");
        }
    }
}
