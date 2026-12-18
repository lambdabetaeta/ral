# A desk never re-enters its transport

**A host handler that dispatches, probes or ends the transport it is answering panics at that call instead of deadlocking.**

## Why

A `Host` handler runs on the dispatching thread, inside the dispatch that called it, under either carrier. Re-entering that transport would take the session lock its own stack holds on the identity carrier, and on the wire would swallow the outer run's events in the drain loop it runs inside. A hang has no diagnostic; the panic names the rule and the remedy (answer from state the handler captured) at the offending call.

## Where

- `forbid_reentry` over the thread-local `DISPATCHING` registry (`core/src/carrier.rs`). `dispatch_to_report` registers the transport for its extent (`Dispatching::enter`); `probe` and `end` on both carriers consult it (`core/src/carrier/identity.rs`, `core/src/carrier/wire/front.rs`). A raw `Transport::dispatch` is unguarded: hosts dispatch through `dispatch_to_report`, or `dispatch_to_report`, which wraps it.
- Pinned by `desk_reentering_probe_panics_never_hangs` and `desk_reentering_dispatch_panics_never_hangs` (`core/src/carrier/identity/tests.rs`).

## See also

[[design/engine-protocol|engine-protocol]].
