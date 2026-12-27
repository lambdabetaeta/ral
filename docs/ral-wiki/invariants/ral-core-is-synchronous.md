# ral-core is synchronous and arms no host lifetime

**`ral_core` names no async runtime and no host arms a process lifetime: a host times a run only through the wall in its request and owns its own concurrency.**

A run is one blocking call ([[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]). Core sends first-order data to the host through a synchronous `EventSink`; whether a host prints, queues or crosses a channel is its own decision. The wall is a field of the `Run`: core arms the deadline on the run's foreground scope from it, before compiling.

## Why

- Completion is the call returning, so no worker holding a clone of a sink can keep a run open, and a host needs no completion protocol of its own.
- The evaluator is CPU-bound. An async core would colour the evaluator and starve the reactor a host runs it on; async belongs at the host's edge, bridged by a thread.
- A host that armed its own deadline would time the run by hand, past the scope tree that routes cancellation ([[internals/cancellation|cancellation]]).

## Where

- `ral_core_names_no_async_runtime` and `hosts_do_not_arm_process_lifetimes` in `lint/tests/arch/host.rs`: no `tokio` or `spawn_blocking` under `core/src`, no `arm_lifetime` under any host crate.
- exarch's `run_shell` (`exarch/src/shell_eval.rs`) sets `Run { wall: Some(..), .. }` and nothing else times the call.

## See also

[[design/engine-protocol|engine-protocol]], [[internals/a-run-end-to-end|a-run-end-to-end]].
