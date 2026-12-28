# Schemes leave closed

**A scheme leaves its minting unifier only as a graph accepted by `Graph::new`, and one that is decoded is `Unadmitted` until the same check accepts it.**

## Why

A scheme that named nodes of a dropped unifier would alias unrelated types when imported. `Scheme` and `Site` are `Graph`s whose edges index their own node arrays, and `Graph::check` refuses a dangling index (`DanglingNode`), a variable described twice (`VariableConflict`) and a cycle through no data constructor (`UnguardedCycle`). The check sits where a graph is made and where one is admitted, never at a consumer, so a scheme can be stored, shipped to a child and imported anywhere.

## Where

- `Graph::new` (`core/src/ty/graph.rs`), reached by `Unifier::snapshot_scheme` (`core/src/typecheck/unify/graph.rs`), `Binders::close` (`core/src/ty/scheme.rs`).
- `Unadmitted::admit` (`core/src/marshal/read/ir.rs`), for the schemes and sites of a parent's image and of the baked prelude ([[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]]).
- Tests: `a_dangling_index_of_either_sort_is_refused_where_it_is_written`, `a_cycle_is_refused_unless_it_passes_through_data`, `a_variable_is_described_once` (`core/src/ty/graph.rs`); `binders_close_preserves_duplicate_spine_labels_and_rejects_dangling_graphs` (`core/src/ty/scheme.rs`).

## See also

[[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a-weak-type-beneath-a-thunk-does-not-cross-units]], [[internals/type-inference|type-inference]], [[map/core/ty|ty]], [[decisions/261206_single-pass-graph-hm|single-pass graph HM]].
