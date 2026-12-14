# Schemes leave closed

**A scheme leaves its minting unifier only as a graph accepted by `Graph::new`, so an open scheme is unrepresentable.**

## Why

A scheme that named nodes of a dropped unifier would alias unrelated types when imported. `Scheme` and `Site` are `Graph`s whose edges index their own node arrays, and `Graph::new`, the only constructor, refuses a dangling index (`DanglingNode`), a variable described twice (`VariableConflict`) and a cycle through no data constructor (`UnguardedCycle`). Closedness is the carrier's type, so the check sits at one constructor instead of every consumer, and a scheme can be stored, shipped to a child and imported anywhere.

## Where

- `Graph::new` (`core/src/ty/site.rs`), reached by `Unifier::snapshot_scheme` (`core/src/typecheck/unify/graph.rs`), `Binders::close` (`core/src/ty/scheme.rs`) and deserialisation.
- Tests: `a_dangling_index_of_either_sort_is_refused_where_it_is_written`, `a_cycle_is_refused_unless_it_passes_through_data`, `a_variable_is_described_once` (`core/src/ty/site.rs`); `binders_close_preserves_duplicate_spine_labels_and_rejects_dangling_graphs` (`core/src/ty/scheme.rs`).

## See also

[[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a-weak-type-beneath-a-thunk-does-not-cross-units]], [[internals/type-inference|type-inference]], [[map/core/ty|ty]], [[decisions/261206_single-pass-graph-hm|single-pass graph HM]].
