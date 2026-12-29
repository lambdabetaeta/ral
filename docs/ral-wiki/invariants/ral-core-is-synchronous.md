# ral-core is synchronous

**`ral_core` names no async runtime: a host times a run through the wall in its request and owns its own concurrency.**

A run is one blocking call of `Shell::run`, the only host-facing entry for a program. Core sends first-order data to the host through a synchronous `EventSink`; whether a host prints, queues or crosses a channel is its own decision. The wall is a field of the `Run`: core mints the run's foreground scope with that limit, before compiling.

## Why

- Completion is the call returning, so no worker holding a clone of a sink can keep a run open, and a host needs no completion protocol of its own.
- The evaluator is CPU-bound. An async core would colour the evaluator and starve the reactor a host runs it on; async belongs at the host's edge, bridged by a thread.
- A host that struck the run by its own timer would time it by hand, past the scope tree that routes cancellation ([[internals/cancellation|cancellation]]).

## Where

- `ral_core_names_no_async_runtime` in `lint/tests/arch/host.rs`: no `tokio` or `spawn_blocking` under `core/src`.
- exarch's `run_shell` (`exarch/src/shell_eval.rs`) sets `Run { wall: Some(..), .. }` and nothing else times the call.

## See also

[[design/engine-protocol|engine-protocol]], [[internals/a-run-end-to-end|a-run-end-to-end]].
