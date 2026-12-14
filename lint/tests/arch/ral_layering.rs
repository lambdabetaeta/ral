//! `docs/ral-wiki/invariants/ral-is-a-dag.md` is the prose of this invariant:
//! the `ral` binary is three layers. `protocol` is what the halves say to each
//! other, `engine` is everything that runs on a `Shell`, and the front-ends
//! `batch` and `repl` each hold a transport and never reach each other.

use ral_lint::{
    Graph, assert_layered, contains_word, module_graph, module_path, path, production_code,
    rust_files, workspace_root,
};
use regex::Regex;

/// Test scaffolding, out of line.
const SKIPPED: [&str; 1] = ["testkit"];

/// `(below, above)`: `below` never reaches `above`.
const LAYERED: [(&str, &str); 9] = [
    ("protocol", "engine"),
    ("protocol", "cli"),
    ("engine", "startup"),
    ("engine", "batch"),
    ("engine", "repl"),
    ("cli", "batch"),
    ("cli", "repl"),
    ("surface", "batch"),
    ("surface", "repl"),
];

/// Names only the engine half uses: the shell's mooring and its value closures.
const ENGINE_WORDS: [&str; 3] = ["Mooring", "ValClos", "VClosRef"];

fn graph() -> Graph {
    module_graph(&workspace_root().join("ral/src"), &SKIPPED)
}

#[test]
fn ral_modules_form_a_layered_dag() {
    assert_layered(&graph(), &LAYERED);
}

#[test]
fn the_halves_meet_only_in_protocol() {
    let graph = graph();
    assert!(
        graph["protocol"].is_empty(),
        "`protocol` names {:?}: it is what the halves say to each other, so it names neither",
        graph["protocol"]
    );
    for to in ["repl", "batch", "cli", "startup"] {
        if let Some(p) = path(&graph, "engine", to) {
            panic!(
                "`engine` reaches `{to}` ({}): the engine half never names a front-end; move what \
                 both need into `protocol`",
                p.join(" -> ")
            );
        }
    }
    for (a, b) in [("batch", "repl"), ("repl", "batch")] {
        if let Some(p) = path(&graph, a, b) {
            panic!(
                "`{a}` reaches `{b}` ({}): front-ends never meet; move what both need into \
                 `protocol` or `engine`",
                p.join(" -> ")
            );
        }
    }
}

/// The 1-based lines of `text` that hold `word` as a whole word.
fn word_lines(text: &str, word: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| contains_word(line, word))
        .map(|(i, _)| i + 1)
        .collect()
}

/// The lines of `code` that name `ral_core`'s `Shell`: a whole word `Shell`
/// inside a `use ral_core…;` statement, however nested or spread over lines, or
/// a qualified path `ral_core::…::Shell`. `Invocation::Shell` is not one.
fn shell_lines(code: &str) -> Vec<usize> {
    let import = Regex::new(r"\buse\s+(?:::\s*)?ral_core\b[^;]*;").unwrap();
    let qualified = Regex::new(r"\bral_core(?:\s*::\s*\w+)*\s*::\s*Shell\b").unwrap();
    let line_of = |at: usize| code[..at].matches('\n').count() + 1;
    let mut lines: Vec<usize> = import
        .find_iter(code)
        .flat_map(|m| {
            let first = line_of(m.start());
            word_lines(m.as_str(), "Shell")
                .into_iter()
                .map(move |l| first + l - 1)
        })
        .chain(qualified.find_iter(code).map(|m| line_of(m.start())))
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// The engine's words that `code` names, as `(line, word)`, in line order.
fn engine_words(code: &str) -> Vec<(usize, &'static str)> {
    let mut found: Vec<_> = ENGINE_WORDS
        .iter()
        .flat_map(|word| word_lines(code, word).into_iter().map(move |l| (l, *word)))
        .chain(shell_lines(code).into_iter().map(|l| (l, "Shell")))
        .collect();
    found.sort_unstable();
    found
}

/// Production code outside `engine.rs`, `engine/` and `testkit.rs` names no
/// `Mooring`, `ValClos`, `VClosRef`, nor `ral_core`'s `Shell`.
#[test]
fn only_the_engine_names_a_shell() {
    let src = workspace_root().join("ral/src");
    let mut scanned = 0usize;
    let mut violations = Vec::new();
    for file in &rust_files(&src) {
        if matches!(module_path(&src, file)[0].as_str(), "engine" | "testkit") {
            continue;
        }
        scanned += 1;
        let code = production_code(&std::fs::read_to_string(file).unwrap());
        let shown = file.strip_prefix(workspace_root()).unwrap().display();
        violations.extend(
            engine_words(&code)
                .into_iter()
                .map(|(line, word)| format!("  {shown}:{line} names `{word}`")),
        );
    }
    assert!(scanned > 0, "no source found under ral/src");
    assert!(
        violations.is_empty(),
        "only ral/src/engine/ names a `Shell`, a `Mooring` or a value closure. Reach the \
         engine through the transport, or move the code into the engine half \
         (docs/ral-wiki/invariants/ral-is-a-dag.md):\n{}",
        violations.join("\n")
    );
}

#[test]
fn every_form_of_naming_a_shell_is_caught() {
    let caught = |code| !shell_lines(code).is_empty();
    assert!(caught("use ral_core::Shell;"));
    assert!(caught("pub use ral_core::Shell;"));
    assert!(caught("use ::ral_core::Shell;"));
    assert!(caught("use ral_core::{Shell, Value};"));
    assert!(caught(
        "use ral_core::{shell::runtime::{Break, Mooring}, Shell};"
    ));
    assert!(caught("use ral_core::shell::{runtime::Shell};"));
    assert!(caught("use ral_core::shell::runtime::Shell as S;"));
    assert!(caught("use ral_core::{\n    Value,\n    Shell,\n};"));
    assert!(caught("fn f(_: &ral_core::Shell) {}"));
    assert!(caught("fn f(_: &ral_core::shell::runtime::Shell) {}"));
    assert!(caught("fn f(_: &ral_core :: shell :: runtime :: Shell) {}"));
    assert!(!caught("Invocation::Shell"));
    assert!(!caught("use ral_core::shell::runtime::HookName;"));
    assert!(!caught("use ral_core::{Value, ShellKind};"));
    assert!(!caught("use ral_core::Value;\nuse crate::engine::Shell;"));
}

#[test]
fn a_shell_found_in_a_group_is_blamed_on_its_line() {
    let code = "use ral_core::{\n    Value,\n    Shell,\n};\nfn f(_: ral_core::Shell) {}";
    assert_eq!(shell_lines(code), [3, 5]);
}
