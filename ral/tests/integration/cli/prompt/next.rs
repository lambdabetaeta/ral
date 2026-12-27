//! What a key's handler returns, and what a hook draws, on a pty.

use super::{WAIT, paste, prompt, session, session_args};
use crate::common::plugins_ral;
use crate::common::pty::PtySession;
use ral_core::io::ansi::{BOLD_GREEN, BOLD_RED};
use ral_core::test_helper::{plugins_source, rc_source};
use tempfile::TempDir;

/// A session whose one plugin, `p`, adds `adds`.
fn adding(dir: &TempDir, adds: &str, overrides: &[(&str, &str)]) -> PtySession {
    let plugins = format!("[[name: p, adds: [{adds}]]]");
    plugins_ral(dir.path(), &plugins_source(&plugins));
    let mut keys = vec![("prompt", "`set { 'P> ' }")];
    keys.extend_from_slice(overrides);
    session(dir, 80, &rc_source(&keys))
}

/// A handler of `key` that returns what `body` does with the line, `l`.
fn key(key: &str, guard: &str, body: &str) -> String {
    format!(
        "`key [key: '{key}', guard: {guard}, handler: {{ |[line: l, mode: m, keymap: km]| {body} }}]"
    )
}

fn plain(session: &PtySession) -> String {
    ral_core::io::ansi::strip(&session.text()).replace('\r', "")
}

#[track_caller]
fn shows(session: &mut PtySession, wanted: &str) {
    let seen = session.wait_until(WAIT, |text| {
        ral_core::io::ansi::strip(text)
            .replace('\r', "")
            .contains(wanted)
    });
    assert!(seen, "no {wanted:?}: {}", plain(session));
}

fn read(dir: &TempDir, name: &str) -> String {
    std::fs::read_to_string(dir.path().join(name)).unwrap_or_default()
}

/// Enter the line that stands and wait for the next prompt, the `count`th.
fn enter(session: &mut PtySession, count: usize) {
    session.send("\r");
    prompt(session, count);
}

/// Paint, a guarded pair on one key, push-line, `say` beside an edit and a
/// `complete` hook; and what an editing hook writes itself is dropped.
#[test]
fn what_no_shipped_plugin_does_is_done_by_what_a_hook_returns() {
    let dir = TempDir::new().unwrap();
    let adds = [
        "`buffer-change { |[line: l]| echo NOISE; if $[$l[left] == 'paint'] \
         { [`paint [start: $[-3], end: $[99], style: `error]] } elsif $[$l[right] == 't'] \
         { [`paint [start: $[0], end: $[5], style: `command]] } else { [] } }"
            .into(),
        "`complete { |c| echo NOISE; if $[$c[at][prefix] == 'zz'] \
         { [[replacement: 'zebra', display: 'zebra']] } else { [] } }"
            .into(),
        key("ctrl-t", "`when '^git '", "[`run 'echo for-git >> out']"),
        key("ctrl-t", "`always", "[`run 'echo for-others >> out']"),
        key(
            "ctrl-x ctrl-p",
            "`always",
            "[`edit [left: '', right: ''], `edit $l]",
        ),
        key(
            "ctrl-x ctrl-s",
            "`always",
            "[`edit [...$l, left: \"$l[left]+\"], `say 'SAID']",
        ),
    ]
    .join(", ");
    let mut session = adding(&dir, &adds, &[]);

    paste(&mut session, "paint");
    shows(&mut session, "paint");
    let painted = format!("{BOLD_RED}paint");
    assert!(session.wait_until(WAIT, |text| text.contains(&painted)));
    // The cursor alone moves.
    session.send("\x1b[D");
    let painted = format!("{BOLD_GREEN}paint");
    assert!(session.wait_until(WAIT, |text| text.contains(&painted)));
    session.send([3]);
    prompt(&mut session, 2);

    paste(&mut session, "git ");
    session.send([20]);
    prompt(&mut session, 3);
    session.send([20]);
    prompt(&mut session, 4);
    assert_eq!(read(&dir, "out"), "for-git\nfor-others\n");

    paste(&mut session, "echo kept >> out");
    session.send("\x18\x10");
    prompt(&mut session, 5);
    paste(&mut session, "echo first >> out");
    enter(&mut session, 6);
    enter(&mut session, 7);
    assert_eq!(read(&dir, "out"), "for-git\nfor-others\nfirst\nkept\n");

    paste(&mut session, "echo said");
    session.send("\x18\x13");
    prompt(&mut session, 8);
    shows(&mut session, "SAID\nP> echo said+");
    session.send([3]);
    prompt(&mut session, 9);

    session.send("echo zz\t");
    shows(&mut session, "echo zebra");
    assert!(!plain(&session).contains("NOISE"), "{}", plain(&session));
}

#[test]
fn a_key_is_told_the_mode_and_the_keymap() {
    let dir = TempDir::new().unwrap();
    let adds = key(
        "ctrl-t",
        "`always",
        "if $[$km == `vi] { [`say !{case $m [`insert: { |_| 'typing' }, _: { |_| 'commanding' }]}] } else { [] }",
    );
    let mut session = adding(&dir, &adds, &[("edit-mode", "vi")]);
    session.send([20]);
    shows(&mut session, "typing");
    prompt(&mut session, 2);
    paste(&mut session, "ab");
    session.send("\x1b");
    // The cursor steps back once the Escape is taken as one.
    assert!(session.wait_until(WAIT, |text| text.contains("P> ab\r\x1b[4C")));
    session.send([20]);
    shows(&mut session, "commanding");
}

#[test]
fn a_new_list_goes_in_front_of_what_is_queued() {
    let dir = TempDir::new().unwrap();
    let adds = [
        key(
            "ctrl-x ctrl-p",
            "`always",
            "[`edit [left: '', right: ''], `edit $l]",
        ),
        key(
            "ctrl-t",
            "`always",
            "[`run 'echo inner >> out', `edit [left: 'echo middle >> out', right: '']]",
        ),
    ]
    .join(", ");
    let mut session = adding(&dir, &adds, &[]);
    paste(&mut session, "echo outer >> out");
    session.send("\x18\x10");
    prompt(&mut session, 2);
    session.send([20]);
    prompt(&mut session, 3);
    enter(&mut session, 4);
    enter(&mut session, 5);
    assert_eq!(read(&dir, "out"), "inner\nmiddle\nouter\n");
}

/// A `run` that fails leaves the queue as it was; a Ctrl-C in one, in a hook it
/// fires or at an `edit` drops the `run`s behind it and keeps the line.
#[test]
fn a_ctrl_c_drops_the_queued_runs_and_a_failure_does_not() {
    let dir = TempDir::new().unwrap();
    let first = |next: &str| format!("[{next}, `run 'echo after >> ~/out', `edit $l]");
    let adds = [
        key(
            "ctrl-t",
            "`always",
            &first("`run 'fail [status: 1, message: no]'"),
        ),
        key("alt-r", "`always", &first("`run 'sleep 30'")),
        key("alt-c", "`always", &first("`run 'cd /'")),
        key(
            "alt-e",
            "`always",
            &first("`edit [left: 'echo once', right: '']"),
        ),
        "`chpwd { |_| to-string up > ~/up; sleep 30 }".into(),
    ]
    .join(", ");
    let mut session = adding(&dir, &adds, &[]);
    paste(&mut session, "echo draft >> ~/out");
    session.send([20]);
    prompt(&mut session, 2);
    assert_eq!(read(&dir, "out"), "after\n");
    session.send("\x1br");
    session.wait_for_lent_terminal(WAIT);
    session.send([3]);
    prompt(&mut session, 3);
    session.send("\x1bc");
    let up = dir.path().join("up");
    assert!(session.poll_until(WAIT, |_| up.exists()));
    session.send([3]);
    prompt(&mut session, 4);
    session.send("\x1be");
    prompt(&mut session, 5);
    session.send([3]);
    prompt(&mut session, 6);
    enter(&mut session, 7);
    assert_eq!(read(&dir, "out"), "after\ndraft\n");
}

#[test]
fn a_handler_that_fails_leaves_the_line_and_the_cursor_and_drops_the_runs() {
    let dir = TempDir::new().unwrap();
    let adds = [
        key("ctrl-t", "`always", "cd /; fail [status: 1, message: boom]"),
        key(
            "alt-r",
            "`always",
            "[`edit $l, `run 'echo dropped >> ~/out']",
        ),
    ]
    .join(", ");
    let mut session = adding(&dir, &adds, &[]);
    session.send("\x1br");
    prompt(&mut session, 2);
    paste(&mut session, "echo keep >> out");
    session.send("\x02".repeat(" >> out".len() + 2));
    session.send([20]);
    prompt(&mut session, 3);
    session.send("X");
    shows(&mut session, "keXep");
    session.send("\r");
    prompt(&mut session, 4);
    assert_eq!(read(&dir, "out"), "");
    let text = plain(&session);
    assert_eq!(
        text.matches("plugin 'p' hook 'key ctrl-t'").count(),
        1,
        "{text}"
    );
}

#[test]
fn a_timeout_a_stop_and_an_exit_name_the_hook_once() {
    let dir = TempDir::new().unwrap();
    let adds = "`complete { |_| let _ = sleep 5; [] }, `chpwd { |_| exit 3 }, \
                `post-exec { |e| if $[$e[src] == 'echo stop'] \
                { to-string up > ~/up; sleep 30 } }";
    let mut session = adding(&dir, adds, &[]);
    session.send("echo \t");
    shows(&mut session, "ran over its 500ms");
    session.send([3]);
    prompt(&mut session, 2);
    session.send("cd /");
    enter(&mut session, 3);
    shows(&mut session, "does not end a session");
    session.send("echo stop\r");
    let up = dir.path().join("up");
    assert!(
        session.poll_until(WAIT, |_| up.exists()),
        "{}",
        plain(&session)
    );
    session.send([3]);
    shows(&mut session, "was stopped");
    prompt(&mut session, 4);
    let text = plain(&session);
    for hook in ["complete", "chpwd", "post-exec"] {
        let name = format!("plugin 'p' hook '{hook}'");
        assert_eq!(text.matches(&name).count(), 1, "{name}: {text}");
    }
}

#[test]
fn a_session_that_withholds_the_editor_gives_no_plugin_the_line() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("read-only.ral"),
        "return [allow: [editor: [`read]]]\n",
    )
    .unwrap();
    let adds = [
        "`buffer-change { |_| to-string seen > ~/changed; [] }".into(),
        key("ctrl-x ctrl-t", "`always", "to-string seen > ~/pressed; []"),
        "`handlers [:, hail: { |_| echo hailed >> ~/out }]".into(),
        "`post-exec { |_| echo ran >> ~/out }".into(),
    ]
    .join(", ");
    let plugins = format!("[[name: p, adds: [{adds}]]]");
    plugins_ral(dir.path(), &plugins_source(&plugins));
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    let mut session = session_args(&dir, 80, &rc, &[], &["--capabilities", "read-only.ral"]);
    session.send("hail\x18\x14");
    enter(&mut session, 2);
    assert_eq!(read(&dir, "out"), "hailed\nran\n");
    assert!(!dir.path().join("changed").exists() && !dir.path().join("pressed").exists());
    let text = plain(&session);
    assert_eq!(
        text.matches("no plugin is given the line").count(),
        1,
        "{text}"
    );
}
