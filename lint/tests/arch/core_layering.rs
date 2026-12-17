//! `docs/ral-wiki/invariants/core-is-layered.md` is the prose of this
//! invariant: `ral-core`'s top-level modules partition into the strictly
//! ordered `STRATA` below, every production edge either descends a stratum or
//! stays inside a `Knot`, each `Knot` is a single strongly connected component
//! (ratcheting every cycle break), and `process` names no `authority` path.

use ral_lint::{Graph, crate_graph, workspace_root};
use std::collections::{BTreeMap, BTreeSet};

enum Stratum {
    /// Independent modules at this rank: no edge may run between them or upward.
    Apart(&'static [&'static str]),
    /// A single mutual-dependency cycle at this rank; freeing any member fails
    /// the lint until `STRATA` records the win.
    Knot(&'static str, &'static [&'static str]),
}

impl Stratum {
    fn members(&self) -> &'static [&'static str] {
        match self {
            Self::Apart(members) | Self::Knot(_, members) => members,
        }
    }

    fn is_knot(&self) -> bool {
        matches!(self, Self::Knot(..))
    }

    fn label(&self, rank: usize) -> String {
        match self {
            Self::Apart(_) => format!("stratum {rank}"),
            Self::Knot(name, _) => format!("stratum {rank} (knot `{name}`)"),
        }
    }
}

/// Ordered bottom-to-top partition of `core/src`'s production modules.
///
/// Every edge must descend (`rank(to) < rank(from)`) or stay inside a `Knot`,
/// so strata `0..=5` cannot reach `shell` (stratum 6) transitively.
const STRATA: &[Stratum] = &[
    Stratum::Apart(&["egress", "prelude_manifest", "role", "site", "text"]),
    Stratum::Apart(&["sync"]),
    Stratum::Knot(
        "platform",
        &[
            "authority",
            "data",
            "diagnostic",
            "environ",
            "error",
            "fact",
            "host",
            "io",
            "own",
            "path",
            "process",
            "source",
            "syntax",
            "ty",
            "uutils",
        ],
    ),
    Stratum::Apart(&["external_editor", "ir", "protocol"]),
    Stratum::Apart(&["elaborator", "typecheck"]),
    Stratum::Apart(&["compile"]),
    Stratum::Knot("runtime", &["builtin", "marshal", "shell"]),
    Stratum::Apart(&["engine"]),
    Stratum::Apart(&["carrier"]),
    Stratum::Apart(&["invocation", "lib"]),
];

/// Kosaraju's SCCs on the subgraph of `graph` induced by `members`, ordered
/// bottom-to-top (sink SCCs first, source SCCs last) with each component's
/// module names sorted.
fn strongly_connected_components<'a>(graph: &Graph, members: &[&'a str]) -> Vec<Vec<&'a str>> {
    fn dfs(u: usize, edges: &[Vec<usize>], seen: &mut [bool], out: &mut Vec<usize>) {
        seen[u] = true;
        for &v in &edges[u] {
            if !seen[v] {
                dfs(v, edges, seen, out);
            }
        }
        out.push(u);
    }

    let n = members.len();
    let index: BTreeMap<&str, usize> = members
        .iter()
        .enumerate()
        .map(|(i, &name)| (name, i))
        .collect();
    let mut adj = vec![Vec::new(); n];
    let mut rev = vec![Vec::new(); n];
    for (u, &from) in members.iter().enumerate() {
        let Some(deps) = graph.get(from) else {
            continue;
        };
        for to in deps.keys() {
            if let Some(&v) = index.get(to.as_str())
                && u != v
            {
                adj[u].push(v);
                rev[v].push(u);
            }
        }
    }

    let mut seen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    for u in 0..n {
        if !seen[u] {
            dfs(u, &adj, &mut seen, &mut order);
        }
    }

    seen.fill(false);
    let mut components = Vec::new();
    for u in order.into_iter().rev() {
        if !seen[u] {
            let mut indices = Vec::new();
            dfs(u, &rev, &mut seen, &mut indices);
            let mut names: Vec<&'a str> = indices.into_iter().map(|i| members[i]).collect();
            names.sort_unstable();
            components.push(names);
        }
    }
    components.reverse();
    components
}

/// Checks a module graph against `strata`:
/// 1. `strata` is an exact, duplicate-free partition of `graph`'s modules;
/// 2. every edge `u -> v` (`u != v`) strictly descends `strata` or stays inside
///    a `Knot`; and
/// 3. every `Knot` is a single nontrivial strongly connected component on its
///    induced subgraph.
fn layering_faults(graph: &Graph, strata: &[Stratum]) -> Vec<String> {
    let mut faults = Vec::new();
    let mut rank: BTreeMap<&str, usize> = BTreeMap::new();

    for (i, stratum) in strata.iter().enumerate() {
        for &module in stratum.members() {
            if let Some(&prev) = rank.get(module) {
                faults.push(format!(
                    "duplicate module `{module}` in STRATA ({} and {})",
                    strata[prev].label(prev),
                    stratum.label(i),
                ));
            } else {
                rank.insert(module, i);
            }
        }
    }

    for (&module, &i) in &rank {
        if !graph.contains_key(module) {
            faults.push(format!(
                "unknown module `{module}` in {} (not in crate graph)",
                strata[i].label(i),
            ));
        }
    }
    for module in graph.keys() {
        if !rank.contains_key(module.as_str()) {
            faults.push(format!(
                "missing module `{module}`: present in crate graph but absent from STRATA"
            ));
        }
    }

    for (from, deps) in graph {
        let Some(&from_rank) = rank.get(from.as_str()) else {
            continue;
        };
        for (to, at) in deps {
            if from == to {
                continue;
            }
            let Some(&to_rank) = rank.get(to.as_str()) else {
                continue;
            };
            if to_rank > from_rank {
                faults.push(format!(
                    "upward edge `{from}` ({}) -> `{to}` ({}) at {at}: dependencies must descend \
                     STRATA",
                    strata[from_rank].label(from_rank),
                    strata[to_rank].label(to_rank),
                ));
            } else if to_rank == from_rank && !strata[from_rank].is_knot() {
                faults.push(format!(
                    "intra-stratum edge `{from}` -> `{to}` inside apart {} at {at}: split into \
                     distinct strata or invert the dependency",
                    strata[from_rank].label(from_rank),
                ));
            }
        }
    }

    for (i, stratum) in strata.iter().enumerate() {
        let Stratum::Knot(name, members) = stratum else {
            continue;
        };
        if members.len() < 2 {
            faults.push(format!(
                "knot `{name}` at stratum {i} lists {} module(s): a Knot requires a cycle of at \
                 least two modules; use Apart",
                members.len(),
            ));
            continue;
        }
        let distinct: BTreeSet<&str> = members.iter().copied().collect();
        if distinct.len() != members.len() || members.iter().any(|m| !graph.contains_key(*m)) {
            continue;
        }
        let sccs = strongly_connected_components(graph, members);
        if sccs.len() != 1 {
            let shown: Vec<String> = sccs
                .iter()
                .map(|comp| format!("[{}]", comp.join(", ")))
                .collect();
            faults.push(format!(
                "knot `{name}` at stratum {i} splits into {} SCCs (bottom-to-top: {}): update \
                 STRATA to record the win",
                sccs.len(),
                shown.join(" < "),
            ));
        }
    }

    faults
}

fn core_graph() -> Graph {
    crate_graph(&workspace_root().join("core/src/lib.rs"))
}

#[test]
fn core_modules_respect_strata() {
    let graph = core_graph();
    let faults = layering_faults(&graph, STRATA);
    assert!(
        faults.is_empty(),
        "ral-core violates STRATA (docs/ral-wiki/invariants/core-is-layered.md):\n  - {}",
        faults.join("\n  - "),
    );
}

#[test]
fn process_names_no_authority_path() {
    let graph = core_graph();
    assert!(
        graph.contains_key("authority"),
        "no module `authority` in core/src/lib.rs"
    );
    let deps = graph
        .get("process")
        .expect("no module `process` in core/src/lib.rs");
    if let Some(at) = deps.get("authority") {
        panic!(
            "`process` reaches `authority` at {at}: the sandbox lowers its decisions into \
             process-level values (a jail's network, the compiled deny-set, an AppContainer \
             token); see docs/ral-wiki/invariants/core-is-layered.md"
        );
    }
}

fn synthetic_graph(nodes: &[&str], edges: &[(&str, &str)]) -> Graph {
    let mut g: Graph = nodes
        .iter()
        .map(|&n| (n.to_owned(), BTreeMap::new()))
        .collect();
    for &(from, to) in edges {
        g.entry(from.to_owned())
            .or_default()
            .insert(to.to_owned(), format!("{from}.rs:1"));
    }
    g
}

#[test]
fn valid_layered_graph_with_apart_and_knot_passes() {
    let strata = &[
        Stratum::Apart(&["leaf_a", "leaf_b"]),
        Stratum::Knot("mid", &["m1", "m2", "m3"]),
        Stratum::Apart(&["top"]),
    ];
    let graph = synthetic_graph(
        &["leaf_a", "leaf_b", "m1", "m2", "m3", "top"],
        &[
            ("m1", "m2"),
            ("m2", "m3"),
            ("m3", "m1"),
            ("m1", "leaf_a"),
            ("m3", "leaf_b"),
            ("top", "m2"),
            ("top", "leaf_a"),
        ],
    );
    let faults = layering_faults(&graph, strata);
    assert!(faults.is_empty(), "unexpected faults: {faults:?}");
}

#[test]
fn upward_edge_is_refused() {
    let strata = &[Stratum::Apart(&["low"]), Stratum::Apart(&["high"])];
    let graph = synthetic_graph(&["low", "high"], &[("low", "high")]);
    let faults = layering_faults(&graph, strata);
    assert_eq!(faults.len(), 1, "faults: {faults:?}");
    assert!(
        faults[0].contains("upward edge")
            && faults[0].contains("`low`")
            && faults[0].contains("`high`")
            && faults[0].contains("low.rs:1"),
        "unexpected fault: {}",
        faults[0],
    );
}

#[test]
fn intra_apart_edge_is_refused() {
    let strata = &[Stratum::Apart(&["a", "b"])];
    let graph = synthetic_graph(&["a", "b"], &[("a", "b")]);
    let faults = layering_faults(&graph, strata);
    assert_eq!(faults.len(), 1, "faults: {faults:?}");
    assert!(
        faults[0].contains("intra-stratum edge")
            && faults[0].contains("`a` -> `b`")
            && faults[0].contains("a.rs:1"),
        "unexpected fault: {}",
        faults[0],
    );
}

#[test]
fn two_component_knot_is_refused() {
    let strata = &[Stratum::Knot("cycle", &["a", "b", "c"])];
    let graph = synthetic_graph(&["a", "b", "c"], &[("a", "b"), ("b", "a"), ("c", "a")]);
    let faults = layering_faults(&graph, strata);
    assert_eq!(faults.len(), 1, "faults: {faults:?}");
    assert!(
        faults[0].contains("splits into 2 SCCs") && faults[0].contains("[a, b] < [c]"),
        "unexpected fault: {}",
        faults[0],
    );
}

#[test]
fn missing_unknown_and_duplicate_modules_are_refused() {
    let missing_graph = synthetic_graph(&["a", "b"], &[]);
    let missing_faults = layering_faults(&missing_graph, &[Stratum::Apart(&["a"])]);
    assert_eq!(missing_faults.len(), 1, "faults: {missing_faults:?}");
    assert!(
        missing_faults[0].contains("missing module `b`"),
        "unexpected fault: {}",
        missing_faults[0],
    );

    let unknown_graph = synthetic_graph(&["a"], &[]);
    let unknown_faults = layering_faults(&unknown_graph, &[Stratum::Apart(&["a", "ghost"])]);
    assert_eq!(unknown_faults.len(), 1, "faults: {unknown_faults:?}");
    assert!(
        unknown_faults[0].contains("unknown module `ghost`"),
        "unexpected fault: {}",
        unknown_faults[0],
    );

    let dup_graph = synthetic_graph(&["a", "b"], &[]);
    let dup_faults = layering_faults(
        &dup_graph,
        &[Stratum::Apart(&["a"]), Stratum::Apart(&["a", "b"])],
    );
    assert_eq!(dup_faults.len(), 1, "faults: {dup_faults:?}");
    assert!(
        dup_faults[0].contains("duplicate module `a`"),
        "unexpected fault: {}",
        dup_faults[0],
    );
}
