//! `docs/ral-wiki/invariants/ral-is-a-dag.md` is the prose of this invariant:
//! the `ral` binary is three layers. `protocol` is what the halves say to each
//! other, `engine` is everything that runs on a `Shell`, and the front-ends
//! `batch` and `repl` each hold a transport and never reach each other.

use proc_macro2::{TokenStream, TokenTree};
use ral_lint::{
    Graph, assert_layered, crate_graph, parse_production, parse_production_str, path,
    production_files, production_tokens, workspace_root,
};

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

/// Names only the engine half uses: the shell, its mooring and its runtime
/// values. Whole identifiers, so a module-qualified or renamed path still names
/// one; nothing else in `ral` is called `Shell`.
const ENGINE_WORDS: [&str; 3] = ["Shell", "Mooring", "Value"];

fn graph() -> Graph {
    crate_graph(&workspace_root().join("ral/src/main.rs"))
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

/// The engine's words that `tokens` names, as `(line, word)`, in token order.
fn engine_words(tokens: TokenStream) -> Vec<(usize, &'static str)> {
    fn go(tokens: TokenStream, out: &mut Vec<(usize, &'static str)>) {
        for tt in tokens {
            match tt {
                TokenTree::Ident(id) => {
                    if let Some(&word) = ENGINE_WORDS.iter().find(|&&w| id == w) {
                        out.push((id.span().start().line, word));
                    }
                }
                TokenTree::Group(g) => go(g.stream(), out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(tokens, &mut out);
    out
}

/// Production code outside `engine.rs`, `engine/` and `testkit.rs` names no
/// `Shell`, `Mooring` or `Value`.
#[test]
fn only_the_engine_names_a_shell() {
    let root = workspace_root();
    let mut scanned = 0usize;
    let mut violations = Vec::new();
    for (module, file) in production_files(&root.join("ral/src/main.rs")) {
        if module == "engine" {
            continue;
        }
        scanned += 1;
        let tokens = production_tokens(&parse_production(&file));
        let shown = file.strip_prefix(&root).unwrap().display();
        violations.extend(
            engine_words(tokens)
                .into_iter()
                .map(|(line, word)| format!("  {shown}:{line} names `{word}`")),
        );
    }
    assert!(scanned > 0, "no source found under ral/src");
    assert!(
        violations.is_empty(),
        "only ral/src/engine/ names a `Shell`, a `Mooring` or a runtime `Value`. Reach the \
         engine through the transport, or move the code into the engine half \
         (docs/ral-wiki/invariants/ral-is-a-dag.md):\n{}",
        violations.join("\n")
    );
}

#[test]
fn every_form_of_naming_a_shell_is_caught() {
    let words = |code| engine_words(production_tokens(&parse_production_str(code)));
    let caught = |code| words(code).iter().any(|&(_, word)| word == "Shell");
    assert!(caught("use ral_core::Shell;"));
    assert!(caught("use ::ral_core::Shell;"));
    assert!(caught("use ral_core::{\n    RunIo,\n    Shell,\n};"));
    assert!(caught("use ral_core::shell::runtime::Shell as S;"));
    assert!(caught("fn f(_: &ral_core :: shell :: runtime :: Shell) {}"));
    assert!(caught(
        "use ral_core::shell::runtime;\nfn f(_: &runtime::Shell) {}"
    ));
    assert!(caught("use ral_core as core;\nfn f(_: &core::Shell) {}"));
    assert!(!caught("use ral_core::shell::runtime::HookName;"));
    assert!(!caught("use ral_core::{RunIo, ShellKind};"));
    assert!(!caught("fn f(_: &shell::Shells) {}"));
    assert!(!caught(
        "/// Shell\nfn f() -> &'static str { /* Shell */ \"Shell\" // Shell\n}"
    ));
}

#[test]
fn an_engine_word_is_blamed_on_its_line() {
    let code = "use ral_core::{\n    RunIo,\n    Shell,\n};\nfn f(_: runtime::Shell, _: Value) {}";
    assert_eq!(
        engine_words(production_tokens(&parse_production_str(code))),
        [(3, "Shell"), (5, "Shell"), (5, "Value")]
    );
}
