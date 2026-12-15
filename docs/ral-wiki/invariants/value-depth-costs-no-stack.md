# Value depth costs no stack

**Marshalling or dropping a runtime value, and every walk over first-order data, uses host stack constant in its depth; no walk recurses through a closure's captured environment.**

## Why

A lazy stream is a chain of closures, each capturing an environment holding the next node, so a recursive walk over it spends stack once per element. Marshalling and drop must cross the closure boundary, so both are iterative; a walk that stops at a closure head, as the first-order projection does at a thunk, costs constant depth per node. First-order data arrives from guests, files and `from-json`, and two lines of ral nest it 200 000 deep, so its drop, comparison, printing and codecs keep their stacks on the heap. See also [[invariants/a-term-walk-runs-on-the-compile-stack|a term walk runs on the compile stack]], the same rule for syntax.

## Where

- Drop: an `Element` of a list, record or map node and a `ValClos` each queue their value on a thread-local `DISMANTLE_QUEUE` only if it nests, and `ValClos::drop` also queues a nonempty environment. One outermost dismantler drains the queue: it peels a tag spine in a loop and drops the rest in place (`core/src/ir.rs`, `core/src/ir/value.rs`). Why an element, not a node, is the unit: [[invariants/a-drop-costs-what-dies|a drop costs only what dies with it]].
- Marshalling: the writer walks environments with an explicit `Visit::{Open, Close}` stack, dependencies before the row that names them (`core/src/marshal/write.rs`); the reader builds rows in order.
- First-order data: `Items`, `Entries` and `Payload` each drop in a loop (`core/src/data.rs`); every other walk is `FOValue::tokens` or `assemble` (`core/src/data/token.rs`). The wire writes a value from its tokens (`core/src/data/json/write.rs`) and `RawFOValue::validate` walks a node's arena (`core/src/data/json/raw.rs`); `from-json` reads through `core/src/data/json/user.rs`.
- Pinned by `deep_closure_chain_drops_on_a_small_stack` (`core/src/ir/env.rs`), `a_first_order_list_holding_a_deep_tag_chain_drops_on_a_small_stack` and `a_standalone_element_holding_a_deep_tag_chain_drops_on_a_small_stack` (`core/src/ir/value.rs`), `a_hundred_thousand_blocks_round_trip_and_drop_on_small_stacks` (`core/src/marshal/tests/graph.rs`), `deep_values_clone_compare_print_and_drop_in_constant_stack` (`core/src/data/token/tests.rs`), `deep_values_cross_the_wire` (`core/src/data/json/tests.rs`) and `a_list_nested_two_hundred_thousand_deep_encodes_as_json` (`core/tests/integration/api/deep_data.rs`), each on a small thread stack.

## See also

[[design/engine-protocol|engine protocol]], [[decisions/261112_runtime-values-are-value-closures|runtime values are value closures]]
