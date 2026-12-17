# Core's modules are stratified below the runtime

**`ral-core`'s top-level production modules partition into strictly ordered `STRATA` whose edges descend or stay within a single-cycle `Knot`, and `process` names no `authority` path.**

## Why

- Leaves, platform services, `protocol` and the compiler (`ir`, `elaborator`, `typecheck`, `compile`) sit in strata `0..=5`, strictly below the `runtime` knot (`builtin`, `marshal`, `shell`) at stratum `6`, so by induction none of them can transitively reach `shell`.
- Each `Knot` (`platform` and `runtime`) must remain one strongly connected component, ratcheting every cycle break into `STRATA`.
- `process` and `authority` share the `platform` knot, so `process ↛ authority` stays pinned separately: the sandbox lowers policy into process-level values, never the reverse.
- That `authority` can print a grant without the shell follows from the same layering ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).

## Where

- `STRATA`, `Stratum::{Apart, Knot}` and `layering_faults` in `lint/tests/arch/core_layering.rs`, over `ral_lint::crate_graph(&workspace_root().join("core/src/lib.rs"))` (parsed from production ASTs via `syn` with test-only `#[cfg]` items pruned).
- Pinned by `core_modules_respect_strata` (partition completeness, strict descent / intra-`Knot` edges, and single-SCC `Knot` ratchet) and `process_names_no_authority_path` (`!graph["process"].contains_key("authority")`), with synthetic-graph unit tests `valid_layered_graph_with_apart_and_knot_passes`, `upward_edge_is_refused`, `intra_apart_edge_is_refused`, `two_component_knot_is_refused`, and `missing_unknown_and_duplicate_modules_are_refused`.
- The strata are listed on [[map/core|core]]. The lints' failure messages name this page; the slug is fixed.

## See also

[[map/core|core]], [[map/core/authority|authority]], [[invariants/core-names-no-host|core-names-no-host]], [[invariants/ral-is-a-dag|ral-is-a-dag]], [[invariants/exarch-is-a-dag|exarch-is-a-dag]].
