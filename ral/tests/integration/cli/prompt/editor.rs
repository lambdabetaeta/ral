//! The external editor handoff on a pty: a key edits the line without
//! submitting it, and the terminal modes survive every way the editor can exit.

use super::{WAIT, paste, prompt, session_with};
use crate::common::pty::PtySession;
use crate::common::{executable, ral_command};
use ral_core::test_helper::rc_source;
use rustix::termios::SpecialCodeIndex;

/// An editor's part: to write another draft where it was told to wait.
const DRAFT: &str = "[ \"$1\" = --wait ] || exit 9\n[ -t 0 ] && [ -t 1 ] || exit 10\n\
                     printf '^touch edited\\n' > \"$2\"";
/// And to leave the terminal's modes changed.
const CHANGE_MODES: &str = "stty -onlcr intr '^]' || exit 11";

/// Press `keys` over a draft with `$VISUAL` the `sh` program `program`;
/// `interrupted` types the key that made its interrupt.  Back at the prompt,
/// the modes are as before and an Enter runs the draft `wins` names.
fn editor_handoff(keys: &str, program: &str, interrupted: bool, wins: &str) {
    let dir = tempfile::tempdir().unwrap();
    let editor = dir.path().join("my editor");
    executable(&editor, &format!("#!/bin/sh\n{program}\n"));
    let mut command = ral_command();
    command
        .args(["-i", "--norc", "--surface", "readline"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("VISUAL", format!("'{}' --wait", editor.display()))
        .env("TERM", "xterm-256color")
        .env("RAL_INTERACTIVE_MODE", "full");
    let mut session = PtySession::spawn_command(command);
    prompt(&mut session, 1);
    let before = session.termios();
    paste(&mut session, "^touch typed");
    session.send(keys);
    if interrupted {
        let changed = session.wait_until(WAIT, |text| text.contains("CHANGED"));
        assert!(changed, "{}", session.text());
        assert_ne!(session.termios().output_modes, before.output_modes);
        session.send([0x1d]);
    }
    prompt(&mut session, 2);
    let after = session.termios();
    assert_eq!(after.output_modes, before.output_modes);
    let intr = SpecialCodeIndex::VINTR;
    assert_eq!(after.special_codes[intr], before.special_codes[intr]);
    let ran = || ["typed", "edited"].map(|name| dir.path().join(name).exists());
    assert_eq!(ran(), [false, false], "submitted without an Enter");
    assert_eq!(
        session.text().contains("external editor"),
        wins == "typed",
        "a failed edit is reported: {}",
        session.text()
    );
    session.send("\r");
    prompt(&mut session, 3);
    assert_eq!(
        ran(),
        ["typed", "edited"].map(|name| name == wins),
        "{}",
        session.text()
    );
}

#[test]
fn a_successful_edit_replaces_the_draft_without_submitting_it() {
    for keys in ["\x07", "\x18\x05"] {
        let program = format!("{DRAFT}\n{CHANGE_MODES}");
        editor_handoff(keys, &program, false, "edited");
    }
}

/// An editor ignoring SIGTTOU could change the modes in the background: were it
/// lent the terminal only after it started, a race, run a few times.
#[test]
fn rapid_editor_ignoring_sigttou_restores_pre_spawn_modes() {
    for _ in 0..4 {
        let program = format!("trap '' TTOU\n{CHANGE_MODES}\n{DRAFT}");
        editor_handoff("\x07", &program, false, "edited");
    }
}

#[test]
fn a_failed_or_interrupted_edit_keeps_the_draft() {
    let failed = format!("{DRAFT}\n{CHANGE_MODES}\nexit 7");
    editor_handoff("\x07", &failed, false, "typed");
    let blocked = format!("{DRAFT}\n{CHANGE_MODES}\nprintf CHANGED; exec sleep 60");
    editor_handoff("\x07", &blocked, true, "typed");
}

#[test]
fn the_newline_an_editor_ends_its_file_with_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let editor = dir.path().join("editor");
    executable(&editor, "#!/bin/sh\nprintf 'echo edited\\n' > \"$1\"\n");
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    let env = [("VISUAL", editor.to_str().unwrap())];
    let mut session = session_with(&dir, 80, &rc, &env);
    session.send([7]);
    prompt(&mut session, 2);
    session.send(" > out\r");
    prompt(&mut session, 3);
    let out = std::fs::read_to_string(dir.path().join("out")).unwrap();
    assert_eq!(out, "edited\n", "{:?}", session.text());
}
