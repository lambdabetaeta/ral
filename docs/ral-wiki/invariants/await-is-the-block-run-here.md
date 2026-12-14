# `await` is the block run here

**`await $h` is observationally the handle's block run at the await: the same value or failure, and the bytes the block wrote to its stdout then its stderr written to the awaiter's own sinks.**

## Why

- The sinks are the awaiter's: inside a capture `let x = await $h` binds what `let x = !{ … }` would, and under `2> f` the stderr goes to `f`.
- The ending is the block's: a value returned, an error raised as it stands, an `exit` or a stop re-raised, a panic resumed. A handle carries its block's grade, `await : Handle^ε α → F^ε α`.
- A stop of the awaiter's scope unwinds the wait and claims nothing; the worker stays awaitable.
- The equation excludes what an inline run cannot share or have: shell state the block set (`cd`, `within [env:]`, status), the interleaving of stdout with stderr, and a cancelled or timed-out ending. A block that spawns joins its children before it settles ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]).

## Where

- `await_handle`, `join`, `exact`, `replay` and `first_ready` (`core/src/shell/builtins/concurrency/eliminate.rs`); `End::into_settled` (`core/src/shell/runtime/flow.rs`).
- Tests: `await_replays_the_workers_bytes_then_returns_its_value`, `await_raises_a_failed_block_after_replaying`, `await_unwinds_on_foreground_cancel_sparing_the_worker` (`core/src/shell/builtins/concurrency/tests.rs`).

## See also

[[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]], [[internals/workers|workers]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.2.
