# A drop costs only what dies with it

**Dropping a persistent collection releases a shared block, node or chunk by reference count without walking its contents.**

## Why

A list of 64 or more elements and a map of more than 16 entries are trees, and a tree that `cons`, `snoc`, `suffix` or `insert_many` makes from one shares chunks and tree nodes with it. Even when an outer `Value` has only one owner, its `imbl` chunks can still belong to another collection. Consuming the old collection element by element would copy those shared chunks, making a loop over `[x, ...rest]` or `[...acc, x]` cost Θ(n²) in drop alone. A smaller collection is one block, which lends what is made from it nothing but clones of its elements, and whose last owner drops at most 63.

## Where

- `Value::drop`, `nests` and `dismantle` (`core/src/shell/runtime/value.rs`): every nesting `Repr` (non-empty `List` and `Map`, payload-bearing `Variant`, non-empty-env `Thunk`, `Handle::Live`) goes onto the thread-local `DISMANTLE_QUEUE` and its slot becomes `Repr::Unit`; `Option<Arc<Value>>` variant spines peel iteratively only while uniquely referenced (stopping at shared payloads), a shared block (`ThinArc`), tree (`Arc`) or `imbl` chunk is released by its count alone, and only dead elements re-enter `Value::drop`.
- Pinned by the corpus test `tests/run/lang/list-recursion-is-linear.ral`, which walks and builds lists of 100 000 elements, and `fifo_queue_drops_every_dequeued_element` (`core/src/shell/runtime/value/list.rs`).

## See also

[[invariants/value-depth-costs-no-stack|value depth costs no stack]]
