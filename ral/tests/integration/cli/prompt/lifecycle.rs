//! The interactive prompt on a pty: redrawing under plugins, continuing
//! incomplete input, and accepting a key plugin's selection.

use super::{WAIT, paste, prompt, session};
use crate::common::{executable, link, plugins_ral};
use ral_core::test_helper::{plugins_source, rc_source};
use std::path::Path;
use tempfile::TempDir;
use unicode_width::UnicodeWidthStr;

// Only the terminal operations emitted by these fixtures; unknown controls fail.
pub(super) struct Screen {
    cols: usize,
    row: usize,
    col: usize,
    lines: Vec<Vec<char>>,
}

impl Screen {
    pub(super) fn read(text: &str, cols: usize) -> Self {
        let mut screen = Self {
            cols,
            row: 0,
            col: 0,
            lines: vec![vec![' '; cols]; 40],
        };
        let text: String = text
            .split_inclusive('\n')
            .filter(|line| !ral_core::io::ansi::strip(line).starts_with("[[DEBUG]"))
            .collect();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            if let Some(csi) = rest.strip_prefix("\x1b[") {
                let end = csi
                    .find(|c: char| ('@'..='~').contains(&c))
                    .expect("complete CSI");
                let (params, command) = csi.split_at(end);
                let n = params.parse::<usize>().unwrap_or(1).max(1);
                match command.as_bytes()[0] {
                    b'A' => screen.row = screen.row.saturating_sub(n),
                    b'B' => screen.row += n,
                    b'C' => screen.col = (screen.col.min(cols - 1) + n).min(cols - 1),
                    b'D' => screen.col = screen.col.min(cols - 1).saturating_sub(n),
                    b'J' if params.is_empty() || params == "0" => {
                        screen.lines[screen.row][screen.col.min(cols)..].fill(' ');
                        screen.lines[screen.row + 1..]
                            .iter_mut()
                            .for_each(|line| line.fill(' '));
                    }
                    b'K' if params.is_empty() || params == "0" => {
                        screen.lines[screen.row][screen.col.min(cols)..].fill(' ');
                    }
                    b'm' | b'h' | b'l' => (),
                    other => panic!("unexpected CSI {params}{:?}", char::from(other)),
                }
                rest = &command[1..];
            } else if let Some(osc) = rest.strip_prefix("\x1b]") {
                let end = osc.find('\x07').expect("BEL-terminated title");
                rest = &osc[end + 1..];
            } else {
                let ch = rest.chars().next().unwrap();
                match ch {
                    '\r' => screen.col = 0,
                    '\n' => screen.row += 1,
                    '\t' => screen.col = ((screen.col / 8 + 1) * 8).min(cols - 1),
                    '\x07' => (),
                    c if c.is_control() => panic!("unexpected terminal control {c:?}"),
                    _ => {
                        let end = rest.find(char::is_control).unwrap_or(rest.len());
                        screen.draw(&rest[..end]);
                        rest = &rest[end..];
                        continue;
                    }
                }
                rest = &rest[ch.len_utf8()..];
            }
        }
        screen
    }

    fn draw(&mut self, text: &str) {
        let mut width = 0;
        for (offset, ch) in text.char_indices() {
            let next = text[..offset + ch.len_utf8()].width();
            let cells = next.saturating_sub(width);
            width = next;
            if cells == 0 {
                continue;
            }
            if self.col + cells > self.cols {
                self.row += 1;
                self.col = 0;
            }
            self.lines[self.row][self.col] = ch;
            self.col += cells;
        }
    }

    pub(super) fn lines(&self) -> Vec<String> {
        let mut lines: Vec<_> = self
            .lines
            .iter()
            .map(|line| line.iter().collect::<String>().trim_end().to_owned())
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }
}

/// The rows a drawing took are the frontend's to count: `repl::cursor` tests
/// the count, this that the terminal agrees with it at each kind of edge.
#[test]
fn plugin_reedit_erases_the_old_drawing_but_not_previous_output() {
    const COLS: usize = 16;
    for (tail, cells) in [
        ("x", 3),
        ("xZ", 3),
        ("x\nZ", 3),
        ("\t", 4),
        ("界", 4),
        ("👩\u{200d}💻Z", 4),
    ] {
        let buffer = format!("{}{tail}", "x".repeat(COLS - cells - 1));
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("reedit.ral"),
            r#"
            let plugin = { |_| [name: reedit, adds: [`key [key: 'ctrl-t', guard: `always, handler: { |[line: l]|
                to-string "$l[left]$l[right]" > received
                [`edit [left: 'NEW', right: '']]
            }]]] }
        "#,
        )
        .unwrap();
        let file = format!(
            "{}{}",
            link("_reedit", &dir.path().join("reedit.ral")),
            plugins_source("[!{$_reedit[plugin] [:]}]")
        );
        plugins_ral(dir.path(), &file);
        let rc = rc_source(&[
            ("prompt", "`set { 'P> ' }"),
            ("startup", "`set { echo KEEP }"),
        ]);
        let mut session = session(&dir, COLS, &rc);
        paste(&mut session, &buffer);
        session.send([20]);
        prompt(&mut session, 2);
        let redrawn = session.wait_until(WAIT, |text| text.contains("P> NEW"));
        assert!(redrawn, "{buffer:?}: {}", session.text());
        let received = std::fs::read_to_string(dir.path().join("received")).unwrap();
        assert_eq!(received, buffer);
        let text = session.text();
        assert_eq!(
            Screen::read(&text, COLS).lines(),
            ["KEEP", "P> NEW"],
            "{buffer:?}: {text:?}"
        );
    }
}

#[test]
fn a_key_that_sets_and_accepts_a_line_shows_the_line_that_runs() {
    let dir = TempDir::new().unwrap();
    let plugin = "[[name: p, adds: [`key [key: 'ctrl-t', \
                  guard: `always, handler: { |_| \
                  [`run 'echo ran'] }]]]]";
    plugins_ral(dir.path(), &plugins_source(plugin));
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    let mut session = session(&dir, 80, &rc);
    paste(&mut session, "echo typed");
    session.send([20]);
    prompt(&mut session, 2);
    let shown = session.wait_until(WAIT, |text| {
        Screen::read(text, 80).lines() == ["P> echo ran", "ran", "P>"]
    });
    assert!(shown, "{:?}", session.text());
}

/// Draft `first`, `key` it and draft `second`: both lines stay on the screen
/// and unrun until an Enter runs them; return what they wrote to `out`.
fn drafted_over_two_lines(first: &str, key: u8, second: &str) -> String {
    let dir = TempDir::new().unwrap();
    let out = dir.path().join("out");
    let mut session = session(&dir, 80, &rc_source(&[("prompt", "`set { 'P> ' }")]));
    paste(&mut session, first);
    session.send([key]);
    paste(&mut session, second);
    let drawn = session.wait_until(WAIT, |text| {
        Screen::read(text, 80).lines() == [&format!("P> {first}"), second]
    });
    assert!(drawn, "{:?}", session.text());
    assert!(!out.exists(), "the draft ran before Enter");
    session.send("\r");
    prompt(&mut session, 2);
    std::fs::read_to_string(out).unwrap()
}

#[test]
fn ctrl_j_and_an_enter_in_incomplete_syntax_draft_another_line() {
    let ran = drafted_over_two_lines("echo first >> out", b'\n', "echo second >> out");
    assert_eq!(ran, "first\nsecond\n");
    let ran = drafted_over_two_lines("echo 'first", b'\r', "second' > out");
    assert_eq!(ran, "first\nsecond\n");
}

#[test]
fn stock_zoxide_key_accepts_a_crlf_selector_path() {
    let dir = TempDir::new().unwrap();
    let destination = dir.path().join("selected directory");
    std::fs::create_dir(&destination).unwrap();
    let resolved = ral_core::path::shown(ral_core::test_helper::real(&destination).as_path());
    executable(
        &dir.path().join("zoxide"),
        &format!(
            "#!/bin/sh\ncase \"$1\" in\nquery) printf '%s\\r\\n' '{}' ;;\n\
             add) printf '%s' \"$3\" > \"$HOME/recorded\" ;;\n*) exit 2 ;;\nesac\n",
            destination.display()
        ),
    );
    let stock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/zoxide.ral");
    let file = format!(
        "{}{}",
        link("_zoxide", &stock),
        plugins_source("[!{$_zoxide[plugin] []}]")
    );
    plugins_ral(dir.path(), &file);
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    let mut session = session(&dir, 80, &rc);
    session.send("\x1bz");
    prompt(&mut session, 2);
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("recorded"), resolved, "{:?}", session.text());
    paste(&mut session, "to-string !{cwd} > ../actual");
    session.send("\r");
    prompt(&mut session, 3);
    assert_eq!(read("actual"), resolved);
}
