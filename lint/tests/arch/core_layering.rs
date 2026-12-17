//! `docs/ral-wiki/invariants/core-below-shell.md` is the prose of this
//! invariant: the low modules of core name no `crate::shell` path, nor an item
//! `lib.rs` re-exports from `shell::`, directly or through `super::`, in
//! production code; and `process` names no `authority` path either.

use ral_lint::{crate_graph, workspace_root};

/// The modules below the shell; `data` is theirs too (`data::print`).
const BELOW_SHELL: [&str; 10] = [
    "authority",
    "data",
    "egress",
    "environ",
    "fact",
    "host",
    "io",
    "own",
    "path",
    "process",
];

#[test]
fn core_below_shell_names_no_shell_path() {
    let graph = crate_graph(&workspace_root().join("core/src/lib.rs"));
    assert!(
        graph.contains_key("shell"),
        "no module `shell` in core/src/lib.rs"
    );
    for module in BELOW_SHELL {
        let deps = graph
            .get(module)
            .unwrap_or_else(|| panic!("no module `{module}` in core/src/lib.rs"));
        if let Some(at) = deps.get("shell") {
            panic!(
                "`{module}` reaches `shell` at {at}: lower modules exchange domain data and the \
                 shell interprets it; move the shell side up \
                 (docs/ral-wiki/invariants/core-below-shell.md)"
            );
        }
    }
}

#[test]
fn process_names_no_authority_path() {
    let graph = crate_graph(&workspace_root().join("core/src/lib.rs"));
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
             token); see docs/ral-wiki/invariants/core-below-shell.md"
        );
    }
}
