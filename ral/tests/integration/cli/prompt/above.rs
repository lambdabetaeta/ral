//! Nobody waits on the editor for good: Tab, workers and hooks that print
//! while a line is edited.

use super::lifecycle::Screen;
use super::{WAIT, prompt, session};
use crate::common::plugins_ral;
use crate::common::pty::PtySession;
use ral_core::test_helper::{plugins_source, rc_source};
use tempfile::TempDir;

/// A session with `files` to complete and `plugins` loaded.
fn editing(dir: &TempDir, files: &[&str], plugins: &str) -> PtySession {
    for file in files {
        std::fs::write(dir.path().join(file), "").unwrap();
    }
    plugins_ral(dir.path(), &plugins_source(plugins));
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    session(dir, 80, &rc)
}

fn plain(session: &PtySession) -> String {
    ral_core::io::ansi::strip(&session.text()).replace('\r', "")
}

#[track_caller]
fn shows(session: &mut PtySession, wanted: &str) {
    let seen = session.wait_until(WAIT, |text| {
        ral_core::io::ansi::strip(text).contains(wanted)
    });
    assert!(seen, "no {wanted:?}: {}", plain(session));
}

/// Enter `line` and wait for the next prompt, the `count`th.
fn enter(session: &mut PtySession, line: &str, count: usize) {
    session.send(line);
    session.send("\r");
    prompt(session, count);
}

/// `name` talks every hundredth of a second, `lines` times.
fn talker(name: &str, lines: usize) -> String {
    format!(
        "let {name} = watch '{name}' {{ for !{{range $[1] $[{lines}]}} {{ |i| echo $i; sleep 0.01 }} }}"
    )
}

/// The worker lines printed so far.
fn said(session: &PtySession) -> usize {
    plain(session).matches("[w]").count()
}

#[test]
fn a_tab_holds_up_neither_a_worker_nor_ctrl_c() {
    let dir = TempDir::new().unwrap();
    let mut session = editing(&dir, &["amb1", "amb2"], "[]");
    enter(&mut session, &talker("w", 3000), 2);
    enter(
        &mut session,
        "let j = spawn { sleep 1; echo x > settled }",
        3,
    );
    session.send("echo amb\t");
    shows(&mut session, "amb1  amb2");
    let before = said(&session);
    let went_on = session.poll_until(WAIT, |s| said(s) > before + 20);
    assert!(went_on, "the worker stood still: {}", plain(&session));
    let settled = session.poll_until(WAIT, |_| dir.path().join("settled").exists());
    assert!(settled);
    session.send([3]);
    prompt(&mut session, 4);
    enter(&mut session, "echo alive", 5);
    shows(&mut session, "\nalive");
}

#[test]
fn a_talking_worker_is_awaited_after_a_tab() {
    let dir = TempDir::new().unwrap();
    let mut session = editing(&dir, &[], "[]");
    enter(&mut session, &talker("w", 60), 2);
    enter(&mut session, "let w2 = 1", 3);
    session.send("await $w\t");
    shows(&mut session, "w2  ");
    enter(&mut session, "", 4);
    enter(&mut session, "echo alive", 5);
    shows(&mut session, "\nalive");
}

#[test]
fn a_long_list_is_cut_off_asks_nothing_and_leaves_signals_heard() {
    let dir = TempDir::new().unwrap();
    let files: Vec<String> = (0..2000).map(|i| format!("n{i:04}")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let mut session = editing(&dir, &files, "[]");
    session.send("echo n\t");
    shows(&mut session, " more");
    let text = plain(&session);
    assert!(
        text.contains("… and ") && !text.contains("Display all"),
        "{text}"
    );
    session.signal(libc::SIGTERM);
    assert_eq!(session.wait_for_exit(WAIT).code(), Some(143));
}

/// A plugin whose `event` hook runs `body`.
fn hook(event: &str, body: &str) -> String {
    format!("[[name: p, adds: [`{event} {{ |_| {body} }}]]]")
}

const THREE: &str = "let h = watch 'k' { echo one; echo two; echo three }; await $h";

/// Type `keys` one at a time, then run the line.
fn typed(session: &mut PtySession, keys: &str) {
    for key in keys.bytes() {
        session.send([key]);
    }
    enter(session, "", 2);
}

#[test]
fn a_printing_buffer_change_hook_loses_no_key() {
    let many = "let h = watch 'k' { for !{range $[1] $[300]} { |i| echo $i } }; await $h";
    for body in [THREE, many] {
        let dir = TempDir::new().unwrap();
        let mut session = editing(&dir, &[], &hook("buffer-change", &format!("{body}; []")));
        typed(&mut session, "echo qzjx");
        shows(&mut session, "\nqzjx");
    }
}

/// The candidates' common start goes in; the list shows each `display`.
#[test]
fn a_printing_complete_hook_lists_displays_and_inserts_replacements() {
    let dir = TempDir::new().unwrap();
    let body = format!(
        "{THREE}; return [[display: 'shown A', replacement: 'za'], \
         [display: 'shown B', replacement: 'zb']]"
    );
    let mut session = editing(&dir, &[], &hook("complete", &body));
    session.send("echo \t");
    shows(&mut session, "three");
    session.send("\t");
    shows(&mut session, "shown A  shown B");
    typed(&mut session, "q");
    shows(&mut session, "\nzq");
}

/// The start that these two spellings share, `#`, would open a comment.
#[test]
fn a_shared_start_that_is_no_word_is_not_inserted() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("q")).unwrap();
    let mut session = editing(&dir, &["q/it's", "q/a'#b"], "[]");
    enter(&mut session, "cd q", 2);
    session.send("cat \t");
    shows(&mut session, "a'#b  it's");
    session.send("x");
    shows(&mut session, "cat x");
}

/// What a worker prints while a key's handler runs lands above the line, which
/// is erased first.
#[test]
fn a_worker_that_prints_while_a_handler_runs_loses_no_line() {
    let dir = TempDir::new().unwrap();
    let plugin = "[[name: p, adds: [`key [key: 'ctrl-t', guard: `always, handler: { |_| \
                  let h = watch 'k' { for !{range $[1] $[21]} { |i| echo $i; sleep 0.01 } }; \
                  let _ = await $h; \
                  [`edit [left: 'echo new', right: '']] }]]]]";
    let mut session = editing(&dir, &[], plugin);
    session.send("echo old");
    shows(&mut session, "echo old");
    session.send([20]);
    prompt(&mut session, 2);
    let wanted: Vec<String> = (1..=20).map(|i| format!("[k] {i}")).collect();
    let landed = session.wait_until(WAIT, |text| {
        let lines = Screen::read(text, 80).lines();
        lines.last().is_some_and(|last| last == "P> echo new")
            && lines.ends_with(&[wanted.clone(), vec!["P> echo new".into()]].concat())
            && !lines.iter().any(|line| line.contains("echo old"))
    });
    assert!(landed, "{}", plain(&session));
}
