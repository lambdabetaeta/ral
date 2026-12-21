//! The module graph of exarch: a layered DAG, whose frontends reach agents through the port.

use proc_macro2::{TokenStream, TokenTree};
use ral_lint::{
    Graph, assert_layered, crate_graph, parse_production, production_files, production_tokens,
    workspace_root,
};

const LAYERED: [(&str, &str); 19] = [
    ("provider", "record"),
    ("record", "bus"),
    ("record", "schedule"),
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

fn commit_hits(tokens: TokenStream) -> Vec<(usize, String)> {
    const ENTRY: &[&str] = &[
        "commit_to",
        "commit_with",
        "commit_with_at",
        "commit_with_context",
        "begin",
        "close_line",
    ];
    const CONSTRUCTOR: &[&str] = &[
        "decision",
        "judge",
        "lines",
        "found",
        "spawn",
        "hatch",
        "message",
        "payment",
        "self_close",
        "dismiss",
        "clear",
        "rebind",
        "fire",
        "stage",
    ];

    fn go(tokens: TokenStream, record_path: bool, out: &mut Vec<(usize, String)>) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        for (index, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Ident(id) => {
                    let name = id.to_string();
                    if ENTRY.contains(&name.as_str())
                        || record_path && CONSTRUCTOR.contains(&name.as_str())
                    {
                        out.push((id.span().start().line, name));
                    }
                    if id == "record"
                        && let Some([TokenTree::Punct(a), TokenTree::Punct(b), member]) =
                            tokens.get(index + 1..index + 4)
                        && a.as_char() == ':'
                        && b.as_char() == ':'
                    {
                        go(std::iter::once(member.clone()).collect(), true, out);
                    }
                }
                TokenTree::Group(group) => go(group.stream(), record_path, out),
                _ => {}
            }
        }
    }

    let mut out = Vec::new();
    go(tokens, false, &mut out);
    out.sort_unstable();
    out.dedup();
    out
}

#[test]
fn control_entry_points_are_matched_as_items_and_imports_too() {
    let sample = "use crate::record::{spawn as birth, lines};
        let f = Emitter::commit_to;
        let g = RunLog::commit_with_context;
        let h = crate::record::self_close;
        emitter.commit(rows);";
    let hits: Vec<_> = commit_hits(sample.parse().unwrap())
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    assert_eq!(
        hits,
        [
            "lines",
            "spawn",
            "commit_to",
            "commit_with_context",
            "self_close"
        ]
    );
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
