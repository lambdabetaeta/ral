# An enquiry handler never re-enters its transport

**A host handler that dispatches, probes or ends the transport it is answering panics at that call instead of deadlocking.**

## Why

A `Host` handler runs on the dispatching thread, inside the dispatch that called it, under either carrier. Re-entering that transport would take the session lock its own stack holds on the identity carrier, and on the wire would swallow the outer run's events in the drain loop it runs inside. A hang has no diagnostic; the panic names the rule and the remedy (answer from state the handler captured) at the offending call.

## Where

- In exarch, `Agent::ral` borrows the transport from `EngineState` separately from `Dispatch`'s borrows of `Body`, `AgentAddress` and `Fleet`. The enquiry handler therefore has no reference with which to re-enter or probe its own engine (`exarch/src/agent/{shell,enquiry}.rs`).
- Generic carrier hosts can retain a transport reference, so `dispatch_to_report` registers that transport in the thread-local `DISPATCHING` registry and `forbid_reentry` checks it at `dispatch_to_report`, `probe` and `end` (`core/src/carrier.rs`, `core/src/carrier/identity.rs`, `core/src/carrier/wire/front.rs`). Raw `Transport::dispatch` is not a guarded entry point.
- Pinned by `enquiry_handler_cannot_reenter_probe` and `enquiry_handler_cannot_reenter_dispatch` (`core/src/carrier/identity/tests.rs`).

## See also

[[design/engine-protocol|engine-protocol]].
