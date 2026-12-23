//! Stock fzf bindings on a pty, with argv and editor state observed off-screen.

use super::{paste, prompt, session};
use crate::common::{executable, link};
use ral_core::syntax::quote_word;
use ral_core::test_helper::rc_source;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const OBSERVER: &str = r"
let plugin = { |_| [
    name: observer,
    adds: [
        `pre-exec { |ev|
            to-string $ev[src] > ~/submitted
            return $ev[src]
        },
        `key [key: 'ctrl-t', guard: `always, handler: { |_|
            let st = _ed-get
            to-string $st[text] > ~/draft
            to-string $st[cursor] > ~/cursor
            return ()
        }],
    ],
] }
";

#[derive(Clone, Copy)]
enum Widget<'a> {
    Completion(&'a str),
    Cd,
}

/// Press the widget's key at the `▮` of `input`, fzf printing `output` and
/// exiting with `status`: the draft becomes `expected`, nothing is submitted,
/// and fzf was run once on `argv`, if on anything.
fn check_widget(
    dir: &TempDir,
    widget: Widget<'_>,
    input: &str,
    (status, output): (u8, &[u8]),
    expected: &str,
    argv: Option<&[String]>,
) {
    let root = dir.path();
    fs::write(root.join("fzf-output"), output).unwrap();
    executable(
        &root.join("fzf"),
        &format!(
            r#"#!/bin/sh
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
            format!("[:, trigger: {}]", quote_word(trigger)),
            "\t",
        ),
        Widget::Cd => ("fzf-cd", "[:]".to_owned(), "\x1bc"),
    };
    let stock = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../plugins/{name}.ral"));
    let plugins = format!("[!{{$_stock[plugin] {options}}}, !{{$_observer[plugin] [:]}}]");
    let rc = format!(
        "{}{}{}",
        link("_stock", &stock),
        link("_observer", &observer),
        rc_source(&[("prompt", "`set { 'P> ' }"), ("plugins", &plugins)])
    );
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
            fault.contains("plugin 'fzf-completion' hook 'key tab'") && fault.contains("fzf:"),
            "{at}: {fault}"
        );
    }
    assert!(!root.join("submitted").exists(), "{at}: submitted a line");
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
        check_widget(
            &dir,
            Widget::Completion(trigger),
            input,
            (0, b"navy blue\0"),
            expected,
            Some(&path_argv(&root, query)),
        );
    }
}

/// Inside a word or a comment there is nothing to complete, yet Tab is
/// claimed.
#[test]
fn stock_fzf_completion_claims_tab_without_invoking_inside_a_word_or_comment() {
    for input in ["ls 'my dir/**▮suffix'", "ls #**▮"] {
        let dir = TempDir::new().unwrap();
        check_widget(&dir, Widget::Completion("**"), input, (0, b""), input, None);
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
        check_widget(&dir, widget, input, ended, input, Some(argv));
    }
}
