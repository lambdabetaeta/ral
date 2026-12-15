//! `docs/ral-wiki/invariants/ral-is-a-dag.md` is the prose of this invariant:
//! the `ral` binary is three layers. `protocol` is what the halves say to each
//! other, `engine` is everything that runs on a `Shell`, and the front-ends
//! `batch` and `repl` each hold a transport and never reach each other.

use ral_lint::{
    Graph, assert_layered, contains_word, module_graph, module_path, path, production_code,
    rust_files, workspace_root,
};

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

/// Names only the engine half uses: the shell, its mooring and its value
/// closures. Whole words, so a module-qualified or renamed path still names
/// one; nothing else in `ral` is called `Shell`.
const ENGINE_WORDS: [&str; 4] = ["Shell", "Mooring", "ValClos", "VClosRef"];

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

/// The engine's words that `code` names, as `(line, word)`, in line order.
fn engine_words(code: &str) -> Vec<(usize, &'static str)> {
    let mut found: Vec<_> = ENGINE_WORDS
        .iter()
        .flat_map(|word| word_lines(code, word).into_iter().map(move |l| (l, *word)))
        .collect();
    found.sort_unstable();
    found
}

/// Production code outside `engine.rs`, `engine/` and `testkit.rs` names no
/// `Shell`, `Mooring`, `ValClos` or `VClosRef`.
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
    let caught = |code| engine_words(code).iter().any(|&(_, word)| word == "Shell");
    assert!(caught("use ral_core::Shell;"));
    assert!(caught("use ::ral_core::Shell;"));
    assert!(caught("use ral_core::{\n    Value,\n    Shell,\n};"));
    assert!(caught("use ral_core::shell::runtime::Shell as S;"));
    assert!(caught("fn f(_: &ral_core :: shell :: runtime :: Shell) {}"));
    assert!(caught(
        "use ral_core::shell::runtime;\nfn f(_: &runtime::Shell) {}"
    ));
    assert!(caught("use ral_core as core;\nfn f(_: &core::Shell) {}"));
    assert!(!caught("use ral_core::shell::runtime::HookName;"));
    assert!(!caught("use ral_core::{Value, ShellKind};"));
    assert!(!caught("fn f(_: &shell::Shells) {}"));
}

#[test]
fn an_engine_word_is_blamed_on_its_line() {
    let code =
        "use ral_core::{\n    Value,\n    Shell,\n};\nfn f(_: runtime::Shell, _: ValClos) {}";
    assert_eq!(
        engine_words(code),
        [(3, "Shell"), (5, "Shell"), (5, "ValClos")]
    );
}
