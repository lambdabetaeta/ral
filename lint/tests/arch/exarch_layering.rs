//! The module graph of exarch: a layered DAG, whose frontends reach agents through the port.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use ral_lint::{
    Graph, assert_layered, crate_graph, parse_production, production_files, production_tokens,
    workspace_root,
};

const LAYERED: [(&str, &str); 18] = [
    ("provider", "record"),
    ("record", "bus"),
    ("bus", "agent"),
    ("bus", "schedule"),
    ("schedule", "agent"),
    ("shell_eval", "agent"),
    ("agent", "tui"),
    ("agent", "headless"),
    ("agent", "host"),
    ("host", "tui"),
    ("host", "headless"),
    ("agent", "port"),
    ("bus", "port"),
    ("port", "host"),
    ("port", "tui"),
    ("port", "headless"),
    ("host", "vm"),
    ("port", "vm"),
];

fn graph() -> Graph {
    crate_graph(&workspace_root().join("exarch/src/lib.rs"))
}

/// Exarch's top-level modules form a DAG, layered as the pairs in `LAYERED` say.
/// `docs/ral-wiki/invariants/exarch-is-a-dag.md` is the prose of this invariant.
#[test]
fn exarch_modules_form_a_dag() {
    assert_layered(&graph(), &LAYERED);
}

#[test]
fn frontends_reach_agents_through_the_port() {
    let graph = graph();
    for (m, forbidden) in [
        ("tui", &["agent", "bus", "host"][..]),
        ("headless", &["agent", "bus", "host"][..]),
        ("vm", &["agent", "bus"][..]),
    ] {
        for d in forbidden {
            if let Some(at) = graph[m].get(*d) {
                panic!("`{m}` names `{d}` directly at {at}: reach agents through `port`");
            }
        }
    }
    for (m, deps) in &graph {
        if m != "lib"
            && let Some(at) = deps.get("vm")
        {
            panic!("module `{m}` depends on `vm` at {at}, but only `lib` may depend on `vm`");
        }
    }
}

fn commit_hits(tokens: TokenStream) -> Vec<(usize, &'static str)> {
    fn go(tokens: TokenStream, out: &mut Vec<(usize, &'static str)>) {
        let tts: Vec<TokenTree> = tokens.into_iter().collect();
        for (i, tt) in tts.iter().enumerate() {
            match tt {
                TokenTree::Ident(id)
                    if id == "commit_to"
                        && matches!(
                            tts.get(i + 1),
                            Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis
                        ) =>
                {
                    out.push((id.span().start().line, "commit_to("));
                }
                TokenTree::Ident(id)
                    if id == "Folds"
                        && matches!(
                            tts.get(i + 1),
                            Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace
                        ) =>
                {
                    out.push((id.span().start().line, "Folds {"));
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

#[test]
fn control_commits_belong_to_record_and_bus() {
    let src = workspace_root().join("exarch/src");
    let files = production_files(&src.join("lib.rs"))
        .into_iter()
        .chain(production_files(&src.join("main.rs")));

    let mut scanned = 0usize;
    for (module, file) in files {
        if matches!(module.as_str(), "record" | "bus") {
            continue;
        }
        scanned += 1;
        let hits = commit_hits(production_tokens(&parse_production(&file)));
        assert!(
            hits.is_empty(),
            "{} constructs a control commit outside record/ and bus/: {hits:?}",
            file.display()
        );
    }
    assert!(scanned > 0, "no source found under exarch/src");
}
