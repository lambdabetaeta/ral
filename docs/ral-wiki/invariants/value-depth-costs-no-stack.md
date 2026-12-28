# Value depth costs no stack

**Marshalling, cloning or dropping a runtime value, and every walk over first-order data, uses host stack constant in its depth; no walk recurses through a closure's captured environment.**

## Why

A lazy stream is a chain of closures, each capturing an environment holding the next node, so a recursive walk over it spends stack once per element. Marshalling and drop must cross the closure boundary, so both are iterative; a walk that stops at a closure head, as the first-order projection does at a thunk, costs constant depth per node. First-order data arrives from guests, files and `from-json`, and two lines of ral nest it 200 000 deep, so its drop, comparison, printing and codecs keep their stacks on the heap. See also [[invariants/a-term-walk-runs-on-the-compile-stack|a term walk runs on the compile stack]], the same rule for syntax.

## Where

- Drop and clone: `Value::drop` queues every nesting `Repr` (`List`, `Map`, payload-bearing `Variant`, non-empty-env `Thunk`, `Handle::Live`) onto a thread-local `DISMANTLE_QUEUE`; one outermost dismantler drains the queue, peeling uniquely referenced `Option<Arc<Value>>` variant spines in a loop (stopping at shared payloads) and dropping the rest in place. `Value::clone` clones every representation — including `Option<Arc<Value>>` variant payloads — in O(1) time and stack (`core/src/shell/runtime/value.rs`). Why shared nodes and chunks are never walked: [[invariants/a-drop-costs-what-dies|a drop costs only what dies with it]].
- Marshalling and syntax: the writer walks environments, lists and maps with an explicit `Visit::{Open, Close}` stack, dependencies before the row that names them (`core/src/marshal/write.rs`); the reader builds rows in order (`core/src/marshal/read.rs`). Recursive `Value::close` (`core/src/shell/runtime/close.rs`) stays bounded because both the parser (`core/src/syntax/parser.rs`) and marshalled IR admission (`admit` in `core/src/marshal/read/ir.rs`) enforce `NESTING_DEPTH_LIMIT` on positive value syntax.
- First-order data: `NodeChildren`, which holds a node's children, drops in a loop (`core/src/data.rs`); every other walk is `FOValue::tokens`, `FOValue::walk` (`core/src/shell/runtime/value/first_order.rs`) or `assemble` (`core/src/data/token.rs`). As JSON a value is the flat list of its tokens, which `one_value` checks in one pass before `assemble` builds from it (`core/src/data/json/raw.rs`, `core/src/data/token.rs`). `core/src/data/json/write.rs` writes a user's JSON, and `from-json` reads through `core/src/data/json/user.rs`.
- Pinned by `deep_values_clone_and_drop_on_a_small_stack` and `deep_values_are_traversed_on_a_small_stack` (`core/src/shell/runtime/value.rs`), `deep_lists_maps_and_captures_cross_and_drop_on_a_tiny_stack` (`core/src/marshal/tests/graph.rs`), `syntactic_value_nesting_is_bounded_at_the_parser_limit` (`core/src/marshal/tests/ir.rs`), `deep_values_clone_compare_print_and_drop_in_constant_stack` (`core/src/data/token/tests.rs`), `deep_values_round_trip_as_json` (`core/src/data/json/tests.rs`) and `json_of_any_depth_is_written_and_read` (`core/src/shell/builtins/codecs.rs`), each on a small thread stack.

## See also

[[design/engine-protocol|engine protocol]], [[decisions/261216_runtime-values-are-evaluated-data|runtime values are evaluated data]]
