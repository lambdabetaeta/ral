# Value depth costs no stack

**Marshalling or dropping a runtime value uses host stack constant in its depth; no walk recurses through a closure's captured environment.**

## Why

A lazy stream is a chain of closures, each capturing an environment holding the next node, so a recursive walk over it spends stack once per element. Marshalling and drop must cross the closure boundary, so both are iterative; a walk that stops at a closure head, as the first-order projection does at a thunk, costs constant depth per node. See also [[invariants/a-term-walk-runs-on-the-compile-stack|a term walk runs on the compile stack]], the same rule for syntax.

## Where

- Drop: `ValClos::drop` queues each environment and each uniquely owned nested node on a thread-local `DISMANTLE_QUEUE`, drained by one outermost dismantler (`core/src/ir/value.rs`).
- Marshalling: the writer walks environments with an explicit `Visit::{Open, Close}` stack, dependencies before the row that names them (`core/src/marshal/write.rs`); the reader builds rows in order.
- Pinned by `deep_closure_chain_drops_on_a_small_stack` (`core/src/ir/env.rs`) and `a_hundred_thousand_blocks_round_trip_and_drop_on_small_stacks` (`core/src/marshal/tests/graph.rs`), each on a small thread stack.

## See also

[[design/engine-protocol|engine protocol]], [[decisions/261112_runtime-values-are-value-closures|runtime values are value closures]]
