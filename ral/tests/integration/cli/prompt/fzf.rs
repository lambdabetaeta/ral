//! Stock fzf bindings on a pty, with argv and editor state observed off-screen.

use super::{paste, prompt, send, session};
use crate::common::link;
use ral_core::syntax::quote_word;
use ral_core::test_helper::rc_source;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;

const OBSERVER: &str = r"
let plugin = { |_| [
    name: observer,
    handlers: [:],
    hooks: [`pre-exec { |ev|
        to-string $ev[src] > ~/submitted
        return $ev[src]
    }],
    keybindings: [[key: 'ctrl-t', guard: `always, handler: { |_|
        let st = _ed-get
        to-string $st[text] > ~/draft
        to-string $st[cursor] > ~/cursor
        return ()
    }]],
] }
";

#[derive(Clone, Copy)]
enum Widget<'a> {
    Completion(&'a str),
    Cd,
}

fn check_widget(
    dir: &TempDir,
    widget: Widget<'_>,
    input: &str,
    (status, output): (u8, &[u8]),
    expected: &str,
    argv: Option<&[&str]>,
) {
    let root = dir.path();
    let fake = root.join("fzf");
    fs::write(root.join("fzf-output"), output).unwrap();
    fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
for arg in "$@"; do printf '%s\000' "$arg"; done >> "$HOME/fzf-argv"
cat "$HOME/fzf-output"
exit {status}
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();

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
    let rc = format!(
        "{}{}{}",
        link("_stock", &stock),
        link("_observer", &observer),
        rc_source(&[
            ("prompt", "`set { 'P> ' }"),
            (
                "plugins",
                &format!("[!{{$_stock[plugin] {options}}}, !{{$_observer[plugin] [:]}}]"),
            ),
        ])
    );
    let mut pty = session(dir, 80, &rc);
    let (left, right) = input.split_once('▮').unwrap();
    paste(&mut pty, &format!("{left}{right}"));
    send(&mut pty, &"\x02".repeat(right.chars().count()));
    send(&mut pty, key);
    prompt(&mut pty, 2);
    send(&mut pty, "\x14");
    prompt(&mut pty, 3);

    let context = format!("{name}, draft {input:?}, fzf status {status}, output {output:?}");
    let terminal = ral_core::io::ansi::strip(&pty.text());
    let diagnostics: Vec<_> = terminal
        .lines()
        .filter(|line| line.contains("plugin '") && !line.starts_with("[[DEBUG]"))
        .collect();
    if status == 2 {
        assert!(
            matches!(diagnostics.as_slice(), [line] if line.contains("plugin 'fzf-completion' hook 'key#0'") && line.contains("fzf:")),
            "{context}: expected one fzf diagnostic, got {diagnostics:?}"
        );
    } else {
        assert!(diagnostics.is_empty(), "{context}: {diagnostics:?}");
    }
    assert!(
        !root.join("submitted").exists(),
        "{context}: the binding submitted a line"
    );
    let (left, right) = expected.split_once('▮').unwrap();
    assert_eq!(
        fs::read_to_string(root.join("draft")).unwrap_or_else(|e| panic!("{context}: draft: {e}")),
        format!("{left}{right}"),
        "{context}: draft text"
    );
    assert_eq!(
        fs::read_to_string(root.join("cursor"))
            .unwrap_or_else(|e| panic!("{context}: cursor: {e}")),
        left.chars().count().to_string(),
        "{context}: character cursor"
    );
    let captured = fs::read_to_string(root.join("fzf-argv"));
    if let Some(argv) = argv {
        let captured = captured.unwrap_or_else(|e| panic!("{context}: fzf argv: {e}"));
        assert_eq!(
            captured.split_terminator('\0').collect::<Vec<_>>(),
            argv,
            "{context}: fzf argv"
        );
    } else {
        assert!(
            matches!(&captured, Err(e) if e.kind() == ErrorKind::NotFound),
            "{context}: expected no fzf invocation, got {captured:?}"
        );
    }
}

fn path_argv<'a>(root_option: &'a str, query: &'a str) -> [&'a str; 7] {
    [
        "--print0",
        "-m",
        "-q",
        query,
        "--walker",
        "file,dir,follow,hidden",
        root_option,
    ]
}

#[test]
fn stock_fzf_completion_replaces_open_quoted_words() {
    for (input, trigger, expected) in [
        ("ls 'my dir/na**▮", "**", "ls 'my dir/navy blue' ▮"),
        ("ls \"my dir/na**▮", "**", "ls 'my dir/navy blue' ▮"),
        ("ls #'my dir/na**▮", "**", "ls 'my dir/navy blue' ▮"),
        (
            "ls café #'my dir/na[+].▮",
            "[+].",
            "ls café 'my dir/navy blue' ▮",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("my dir")).unwrap();
        check_widget(
            &dir,
            Widget::Completion(trigger),
            input,
            (0, b"my dir/navy blue\0"),
            expected,
            Some(&path_argv("--walker-root=my dir", "na")),
        );
    }
}

#[test]
fn stock_fzf_completion_preserves_following_syntax() {
    let dir = TempDir::new().unwrap();
    check_widget(
        &dir,
        Widget::Completion("**"),
        "ls na**▮ | wc",
        (0, b"navy blue\0"),
        "ls 'navy blue' ▮ | wc",
        Some(&path_argv("--walker-root=.", "na")),
    );
}

#[test]
fn stock_fzf_completion_claims_tab_without_invoking_inside_a_word_or_comment() {
    for input in ["ls 'my dir/**▮suffix'", "ls \"ab**▮\"", "ls #**▮"] {
        let dir = TempDir::new().unwrap();
        check_widget(&dir, Widget::Completion("**"), input, (0, b""), input, None);
    }
}

#[test]
fn stock_fzf_completion_distinguishes_literal_tilde_from_home() {
    for (input, absent_query) in [
        ("ls '~/**▮", "~/"),
        ("ls #'~/**▮", "~/"),
        ("ls '~**▮", "~"),
        ("ls #'~**▮", "~"),
    ] {
        for (plant, root, query) in [
            (false, "--walker-root=.", absent_query),
            (true, "--walker-root=./~", ""),
        ] {
            let dir = TempDir::new().unwrap();
            if plant {
                fs::create_dir(dir.path().join("~")).unwrap();
            }
            check_widget(
                &dir,
                Widget::Completion("**"),
                input,
                (0, b"selected file\0"),
                "ls 'selected file' ▮",
                Some(&path_argv(root, query)),
            );
        }
    }
    for input in ["ls ~/**▮", "ls \"~/**▮"] {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("~")).unwrap();
        let home_root = format!("--walker-root={}", ral_core::path::shown(dir.path()));
        check_widget(
            &dir,
            Widget::Completion("**"),
            input,
            (0, b"selected file\0"),
            "ls 'selected file' ▮",
            Some(&path_argv(&home_root, "")),
        );
    }
}

#[test]
fn stock_fzf_bindings_leave_the_draft_when_fzf_selects_nothing() {
    let completion = path_argv("--walker-root=.", "");
    for (widget, input, args) in [
        (Widget::Completion("**"), "ls **▮", completion.as_slice()),
        (Widget::Cd, "echo keep▮ drafting", &["--print0"]),
    ] {
        for output in [b"".as_slice(), b"\0"] {
            let dir = TempDir::new().unwrap();
            check_widget(&dir, widget, input, (0, output), input, Some(args));
        }
    }
}

#[test]
fn stock_fzf_completion_leaves_the_draft_on_interrupt_or_failure() {
    for status in [130, 2] {
        let dir = TempDir::new().unwrap();
        let input = "ls na**▮";
        check_widget(
            &dir,
            Widget::Completion("**"),
            input,
            (status, b""),
            input,
            Some(&path_argv("--walker-root=.", "na")),
        );
    }
}
