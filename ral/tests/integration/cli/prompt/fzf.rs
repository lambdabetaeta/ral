//! The stock pickers on a pty, with argv and editor state observed off-screen.

use super::{paste, prompt, session};
use crate::common::{executable, link, plugins_ral};
use ral_core::syntax::quote_word;
use ral_core::test_helper::{plugins_source, rc_source};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const OBSERVER: &str = r#"
let plugin = { |_| [
    name: observer,
    adds: [
        `pre-exec { |ev|
            to-string $ev[src] > ~/submitted
            return $ev[src]
        },
        `key [key: 'ctrl-t', guard: `always, handler: { |[line: l]|
            to-string "$l[left]$l[right]" > ~/draft
            to-string !{length !{chars $l[left]}} > ~/cursor
            []
        }],
    ],
] }
"#;

#[derive(Clone, Copy)]
enum Widget<'a> {
    Completion(&'a str),
    Cd,
    Files,
    History,
    Zoxide,
}

/// Press the widget's key at the `▮` of `input`, its picker printing `output`
/// and exiting with `status`: the draft becomes `expected`, and the picker was
/// run once on `argv`, if on anything.  Answers the line that ran, if one did.
fn check_widget(
    dir: &TempDir,
    widget: Widget<'_>,
    input: &str,
    (status, output): (u8, &[u8]),
    expected: &str,
    argv: Option<&[String]>,
) -> Option<String> {
    let root = dir.path();
    fs::write(root.join("fzf-output"), output).unwrap();
    let picker = match widget {
        Widget::Zoxide => "zoxide",
        _ => "fzf",
    };
    executable(
        &root.join(picker),
        &format!(
            r#"#!/bin/sh
[ "$1" = add ] && exit 0
for arg in "$@"; do printf '%s\000' "$arg"; done >> "$HOME/fzf-argv"
cat "$HOME/fzf-output"
exit {status}
"#
        ),
    );
    let observer = root.join("observer.ral");
    fs::write(&observer, OBSERVER).unwrap();
    let (name, options, key) = match widget {
        Widget::Completion(trigger) => (
            "fzf-completion",
            format!("[`trigger {}]", quote_word(trigger)),
            "\t",
        ),
        Widget::Cd => ("fzf-cd", "[]".to_owned(), "\x1bc"),
        // The observer has ctrl-t.
        Widget::Files => ("fzf-files", "[`key alt-t]".to_owned(), "\x1bt"),
        Widget::History => ("fzf-history", "[]".to_owned(), "\x12"),
        Widget::Zoxide => ("zoxide", "[]".to_owned(), "\x1bz"),
    };
    let stock = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../plugins/{name}.ral"));
    let plugins = format!("[!{{$_stock[plugin] {options}}}, !{{$_observer[plugin] [:]}}]");
    let file = format!(
        "{}{}{}",
        link("_stock", &stock),
        link("_observer", &observer),
        plugins_source(&plugins)
    );
    plugins_ral(dir.path(), &file);
    let rc = rc_source(&[("prompt", "`set { 'P> ' }")]);
    let mut pty = session(dir, 80, &rc);
    let (left, right) = input.split_once('▮').unwrap();
    paste(&mut pty, &format!("{left}{right}"));
    pty.send("\x02".repeat(right.chars().count()));
    pty.send(key);
    prompt(&mut pty, 2);
    pty.send("\x14");
    prompt(&mut pty, 3);

    let at = format!("{name}, {input:?}, fzf ended {status} with {output:?}");
    let terminal = ral_core::io::ansi::strip(&pty.text());
    let faults: Vec<_> = terminal
        .lines()
        .filter(|line| line.contains("plugin '") && !line.starts_with("[[DEBUG]"))
        .collect();
    assert_eq!(faults.len(), usize::from(status == 2), "{at}: {faults:?}");
    for fault in faults {
        assert!(
            fault.contains(&format!("plugin '{name}' hook 'key "))
                && fault.contains(&format!("{picker}:")),
            "{at}: {fault}"
        );
    }
    let read = |name: &str| fs::read_to_string(root.join(name));
    let (left, right) = expected.split_once('▮').unwrap();
    assert_eq!(read("draft").unwrap(), format!("{left}{right}"), "{at}");
    let cursor = left.chars().count().to_string();
    assert_eq!(read("cursor").unwrap(), cursor, "{at}");
    let ran = read("fzf-argv").ok();
    let ran: Option<Vec<_>> = ran.as_ref().map(|a| a.split_terminator('\0').collect());
    assert_eq!(
        ran,
        argv.map(|argv| argv.iter().map(String::as_str).collect()),
        "{at}"
    );
    read("submitted").ok()
}

/// The argv completion gives fzf to walk `root` for `query`.
fn path_argv(root: &str, query: &str) -> [String; 7] {
    let root = format!("--walker-root={root}");
    [
        "--print0",
        "-m",
        "-q",
        query,
        "--walker",
        "file,dir,follow,hidden",
        &root,
    ]
    .map(str::to_owned)
}

#[test]
fn stock_fzf_completion_replaces_the_word_at_the_cursor() {
    for (input, trigger, root, query, expected) in [
        ("ls na**▮ | wc", "**", ".", "na", "ls 'navy blue' ▮ | wc"),
        ("ls 'my dir/na**▮", "**", "my dir", "na", "ls 'navy blue' ▮"),
        (
            "ls café #'my dir/na[+].▮",
            "[+].",
            "my dir",
            "na",
            "ls café 'navy blue' ▮",
        ),
        // A quoted tilde is a directory's name, or the start of one ...
        ("ls '~/**▮", "**", "~", "", "ls 'navy blue' ▮"),
        ("ls #'~x/**▮", "**", ".", "~x/", "ls 'navy blue' ▮"),
        // ... and one that leads a bare or a double-quoted word is home.
        ("ls ~/**▮", "**", "HOME", "", "ls 'navy blue' ▮"),
        ("ls \"~/**▮", "**", "HOME", "", "ls 'navy blue' ▮"),
    ] {
        let dir = TempDir::new().unwrap();
        for name in ["my dir", "~"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let root = root.replace("HOME", &ral_core::path::shown(dir.path()));
        let ran = check_widget(
            &dir,
            Widget::Completion(trigger),
            input,
            (0, b"navy blue\0"),
            expected,
            Some(&path_argv(&root, query)),
        );
        assert_eq!(ran, None);
    }
}

/// Inside a word or a comment there is nothing to complete, yet Tab is
/// claimed.
#[test]
fn stock_fzf_completion_claims_tab_without_invoking_inside_a_word_or_comment() {
    for input in ["ls 'my dir/**▮suffix'", "ls #**▮"] {
        let dir = TempDir::new().unwrap();
        let widget = Widget::Completion("**");
        let ran = check_widget(&dir, widget, input, (0, b""), input, None);
        assert_eq!(ran, None);
    }
}

#[test]
fn stock_fzf_bindings_leave_the_draft_when_fzf_selects_nothing_or_fails() {
    let completion = path_argv(".", "na");
    for (widget, input, ended, argv) in [
        (
            Widget::Completion("**"),
            "ls na**▮",
            (0, b"".as_slice()),
            &completion[..],
        ),
        (
            Widget::Completion("**"),
            "ls na**▮",
            (130, b""),
            &completion,
        ),
        (Widget::Completion("**"), "ls na**▮", (2, b""), &completion),
        (
            Widget::Cd,
            "echo keep▮ drafting",
            (0, b"\0"),
            &["--print0".to_owned()],
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let ran = check_widget(&dir, widget, input, ended, input, Some(argv));
        assert_eq!(ran, None);
    }
}

#[test]
fn stock_fzf_files_inserts_the_picks_and_history_replaces_the_line() {
    let walk = ["--print0".to_owned()];
    let search = ["--read0", "--print0", "--query", "ec"].map(str::to_owned);
    for (widget, input, ended, expected, argv) in [
        (
            Widget::Files,
            "cat ▮x",
            (0, b"one\0two words\0".as_slice()),
            "cat one 'two words' ▮x",
            &walk[..],
        ),
        (Widget::Files, "cat ▮x", (130, b""), "cat ▮x", &walk),
        (
            Widget::History,
            "ec▮ho",
            (0, b"echo old\n\0echo older\n\n\0"),
            "echo old\necho older▮",
            &search,
        ),
        (Widget::History, "ec▮ho", (1, b""), "ec▮ho", &search),
    ] {
        let dir = TempDir::new().unwrap();
        let ran = check_widget(&dir, widget, input, ended, expected, Some(argv));
        assert_eq!(ran, None);
    }
}

/// A picked folder is entered by a line of its own, and the draft comes back.
#[test]
fn stock_cd_and_zoxide_run_the_pick_and_give_the_draft_back() {
    let walk = ["--print0".to_owned()];
    let query = ["query", "--interactive", "--", "echo ke"].map(str::to_owned);
    for (widget, argv) in [(Widget::Cd, &walk[..]), (Widget::Zoxide, &query)] {
        for (status, picks) in [(0, true), (130, false), (2, false)] {
            let dir = TempDir::new().unwrap();
            let root = ral_core::path::shown(dir.path());
            let output = if picks { root.as_bytes() } else { b"" };
            let draft = "echo ke▮ep";
            let ran = check_widget(&dir, widget, draft, (status, output), draft, Some(argv));
            let cd = picks.then(|| format!("cd {}", quote_word(&root)));
            assert_eq!(ran, cd);
        }
    }
}
