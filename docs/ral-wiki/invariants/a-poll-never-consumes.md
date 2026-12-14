# `poll` never consumes

**`poll` only peeks a running worker's bytes: they leave its buffers exactly once, at completion.**

## Why

- A running worker's output is a cumulative prefix, cloned under the buffer's lock. A drain-on-poll delta would add a second place bytes leave the buffers and could leave `await` a truncated result.
- The price is that polls of a running worker are not idempotent: each reports at least as much output as the last. Once the worker is `ready`, repeated polls agree.
- A `ready` poll copies the result without claiming it, so the one `await` that replays it still can.
- It is how a host without `watch` reads a running worker's output: by pull, not by stream.

## Where

- `HandleInner::snapshot_io` peeks the buffers only while the state is `running`, and clones a `ready` result; `HandleInner::claim_ready` is the one move out; the completion permit takes the buffers once (`core/src/shell/concurrency/handle.rs`).
- `CapturedBytes::peek` clones, `CapturedBytes::take` empties (`core/src/io/sink.rs`).
- `builtin_poll` has the arms `running`, `stopping`, `ready` and `consumed` (`core/src/shell/builtins/concurrency.rs`).
- Tests: `running_to_ready_to_consumed_moves_buffers_without_cloning_and_freezes_stamp` (`core/src/shell/concurrency/handle.rs`), `a_settled_poll_leaves_the_handle_to_await` and `claimers_remove_the_entry_and_poll_never_does` (`core/src/shell/builtins/concurrency/tests.rs`).

## See also

[[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]], [[internals/workers|workers]]; `docs/SPEC.md` §11.2.
