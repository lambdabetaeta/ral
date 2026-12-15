# A drop costs only what dies with it

**Dropping a persistent collection releases a shared node or chunk by reference count without walking its contents.**

## Why

`snoc` and `suffix` share chunks with the old vector. Even when the old node has only one owner, its chunks can still belong to the new node. Consuming the old vector element by element would copy those shared chunks, making a loop over `[x, ...rest]` or `[...acc, x]` cost Θ(n²) in drop alone.

## Where

- `Element`'s `Drop` and `IrData::release` (`core/src/ir.rs`): an element of a list, record or map node releases its value through the data representation's hook; a wire value keeps the default and drops in place.
- `release` and `dismantle` (`core/src/ir/value.rs`): a value that nests goes onto the dismantler's queue; one that does not drops in place.
- Pinned by the corpus test `tests/run/lang/list-recursion-is-linear.ral`, which walks and builds lists of 100 000 elements. Walking shared chunks on every drop would exceed the corpus timeout.

## See also

[[invariants/value-depth-costs-no-stack|value depth costs no stack]], [[decisions/261112_runtime-values-are-value-closures|runtime values are value closures]]
