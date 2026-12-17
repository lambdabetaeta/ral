# A drop costs only what dies with it

**Dropping a persistent collection releases a shared node or chunk by reference count without walking its contents.**

## Why

`cons`, `snoc`, `prefix`, `suffix` and `insert_many` share chunks and tree nodes with the old persistent collection. Even when an outer `Value` has only one owner, its `imbl` chunks can still belong to another collection. Consuming the old collection element by element would copy those shared chunks, making a loop over `[x, ...rest]` or `[...acc, x]` cost Θ(n²) in drop alone.

## Where

- `Value::drop`, `release`, `nests` and `dismantle` (`core/src/shell/runtime/value.rs`): every nesting `Repr` (`List`, `Map`, payload-bearing `Variant`, non-empty-env `Thunk`, partial `Builtin`, `Handle::Live`) goes onto the thread-local `DISMANTLE_QUEUE` and its slot becomes `Repr::Unit`; `Option<Arc<Value>>` variant spines peel iteratively only while uniquely referenced (stopping at shared payloads), `imbl::Vector<Value>` and `imbl::OrdMap<Name, Value>` drop shared chunks by reference count alone, and only dead elements re-enter `Value::drop`.
- Pinned by the corpus test `tests/run/lang/list-recursion-is-linear.ral`, which walks and builds lists of 100 000 elements, and `fifo_queue_drops_every_dequeued_element` (`core/src/shell/runtime/value/list.rs`).

## See also

[[invariants/value-depth-costs-no-stack|value depth costs no stack]], [[decisions/261216_runtime-values-are-evaluated-data|runtime values are evaluated data]]
