# An enquiry handler never re-enters its transport

**A host handler that dispatches, probes or ends the transport it is answering panics at that call instead of deadlocking.**

## Why

A `Host` handler runs on the dispatching thread, inside the dispatch that called it, under either carrier. Re-entering that transport would take the session lock its own stack holds on the identity carrier, and over the socket would swallow the outer run's events in the drain loop it runs inside. A hang has no diagnostic; the panic names the rule and the remedy (answer from state the handler captured) at the offending call.

## Where

- In exarch, `Agent::ral` borrows the transport from `EngineState` separately from `Dispatch`'s borrows of `Body`, `AgentAddress` and `Fleet`. The enquiry handler therefore has no reference with which to re-enter or probe its own engine (`exarch/src/agent/{shell,enquiry}.rs`).
- Generic carrier hosts can retain a transport reference, so `dispatch_to_report` registers that transport in the thread-local `DISPATCHING` registry and `forbid_reentry` checks it at `dispatch_to_report`, `probe` and `end` (`core/src/carrier.rs`, `core/src/carrier/identity.rs`, `core/src/carrier/socket/front.rs`). Raw `Transport::dispatch` is not a guarded entry point.
- A `SessionHost` answers workers on their threads, or over a socket on one of its own, and `end` waits for that thread; so it holds no transport (`core/src/shell/runtime/mooring.rs`). exarch's `ShellHost`, which answers the agents and the board, has an address and a weak hold on the fleet (`exarch/src/agent/engine.rs`).
- Pinned by `an_enquiry_handler_cannot_reenter_its_transport` (`core/src/carrier/identity/tests.rs`).

## See also

[[design/engine-protocol|engine-protocol]].
