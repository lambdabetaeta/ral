# No live handle reaches a child

**A worker handle crosses into a child shell only withheld, and observing a withheld handle fails.**

## Why

- A handle is a capability over a thread and buffers of this process. A marshalled child shares neither, so it receives the handle's title alone and holds it as `Handle::Withheld`, in every value position: a list or map element, a variant payload, a capture of a thunk or a handler arm.
- Each observation (`await`, `poll`, `cancel`, …) goes through `Handle::live`, which refuses a withheld handle with `withheld-handle` naming the title. The failure is ordinary and catchable; the child never blocks on a thread it cannot see.
- A withheld handle pins nothing: it keeps no binding alive against the lease.

## Where

- `Handle::Withheld` and `Handle::live` (`core/src/shell/concurrency/handle.rs`); the writer sends a handle's title (`core/src/marshal/write.rs`) and the reader returns `ValClos::withheld` (`core/src/marshal/read.rs`).
- Test: `live_handles_cross_withheld_in_every_value_position` (`core/src/marshal/tests/values.rs`).

## See also

[[decisions/261112_runtime-values-are-value-closures|runtime-values-are-value-closures]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[internals/workers|workers]], [[internals/binding-leases|binding-leases]].
