//! The module graph of exarch: a layered DAG, whose frontends reach agents through the port.

use ral_lint::{Graph, assert_layered, module_graph, production_code, sources, workspace_root};
use regex::Regex;

/// Modules that are test scaffolding, out of line.
const SKIPPED: [&str; 2] = ["tests", "testkit"];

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
    module_graph(&workspace_root().join("exarch/src"), &SKIPPED)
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
            assert!(
                !graph[m].contains(*d),
                "`{m}` names `{d}` directly: reach agents through `port`"
            );
        }
    }
    for (m, deps) in &graph {
        if m != "lib" {
            assert!(
                !deps.contains("vm"),
                "module `{m}` depends on `vm`, but only `lib` may depend on `vm`"
            );
        }
    }
}

#[test]
fn control_commits_belong_to_record_and_bus() {
    let src = workspace_root().join("exarch/src");
    let capability = Regex::new(r"\bcommit_to\s*\(|\bFolds\s*\{").unwrap();
    for file in sources(&src, &SKIPPED) {
        if file.starts_with(src.join("record")) || file.starts_with(src.join("bus")) {
            continue;
        }
        let code = production_code(&std::fs::read_to_string(&file).unwrap());
        assert!(
            !capability.is_match(&code),
            "{} constructs a control commit outside record/ and bus/",
            file.display()
        );
    }
}
