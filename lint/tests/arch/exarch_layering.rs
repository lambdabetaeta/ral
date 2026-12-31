//! The module graph of exarch: a layered DAG, whose frontends reach agents through the agent directory or,
//! for the TUI, a window on the exarchate.

use ral_lint::{Graph, assert_layered, crate_graph, workspace_root};

const LAYERED: [(&str, &str); 28] = [
    ("provider", "mcp"),
    ("mcp", "agent"),
    ("provider", "record"),
    ("record", "exarchate"),
    ("record", "board"),
    ("board", "exarchate"),
    ("board", "window"),
    ("schedule", "record"),
    ("exarchate", "agent"),
    ("schedule", "agent"),
    ("shell_eval", "agent"),
    ("agent", "tui"),
    ("agent", "headless"),
    ("agent", "host"),
    ("host", "tui"),
    ("host", "headless"),
    ("agent", "agent_directory"),
    ("exarchate", "agent_directory"),
    ("agent_directory", "host"),
    ("agent_directory", "headless"),
    ("host", "vm"),
    ("agent_directory", "vm"),
    ("vm", "product"),
    ("product", "folders"),
    ("provider", "window"),
    ("record", "window"),
    ("agent_directory", "window"),
    ("window", "tui"),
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
fn frontends_reach_agents_through_the_agent_directory() {
    let graph = graph();
    for (m, forbidden) in [
        (
            "tui",
            &["agent", "exarchate", "host", "agent_directory"][..],
        ),
        ("headless", &["agent", "exarchate", "host"][..]),
        ("vm", &["agent", "exarchate"][..]),
        ("folders", &["agent", "exarchate"][..]),
        (
            "product",
            &["agent", "exarchate", "host", "agent_directory"][..],
        ),
    ] {
        for d in forbidden {
            if let Some(at) = graph[m].get(*d) {
                let through = if m == "tui" {
                    "window"
                } else {
                    "agent_directory"
                };
                panic!("`{m}` names `{d}` directly at {at}: reach agents through `{through}`");
            }
        }
    }
    for (m, deps) in &graph {
        if !matches!(m.as_str(), "launch" | "folders" | "product")
            && let Some(at) = deps.get("vm")
        {
            panic!(
                "module `{m}` depends on `vm` at {at}, but only `launch`, `folders` and `product` may"
            );
        }
    }
}
