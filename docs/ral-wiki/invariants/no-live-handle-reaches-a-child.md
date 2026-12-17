# No live handle reaches a child

**A worker handle crosses into a child shell only withheld, and observing a withheld handle fails.**

## Why

- A handle is a capability over a thread and buffers of this process. A marshalled child shares neither, so it receives the handle's title alone and holds it as `Handle::Withheld`, in every value position: a list or map element, a variant payload, a capture of a thunk or a handler arm.
- Omitting a handle binding is not unbinding it: lookup falls through to Σ (dropping `lines ↦ h` exposes Σ's `lines`), removing a list element renumbers positions, and removing a record field changes the shape. `Handle::Withheld` keeps the binding, position, title and type.
- Each observation (`await`, `poll`, `cancel`, …) goes through `Handle::live`, which refuses a withheld handle with `withheld-handle` naming the title. The failure is ordinary and catchable; the child never blocks on a thread it cannot see.
- A withheld handle pins nothing: it keeps no binding alive against the lease.

## Where

- `Handle::Withheld` and `Handle::live` (`core/src/shell/concurrency/handle.rs`); the writer sends a handle's title (`core/src/marshal/write.rs`) and the reader returns `Value::withheld` (`core/src/marshal/read.rs`).
- Test: `live_handles_cross_withheld_in_every_value_position` (`core/src/marshal/tests/values.rs`).

## See also

[[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[internals/workers|workers]], [[internals/binding-leases|binding-leases]].
