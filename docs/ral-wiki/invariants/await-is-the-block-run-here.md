# `await` is the block run here

**`await $h` is observationally the handle's block run at the await: the same value or failure, and the bytes the block wrote to its stdout then its stderr written to the awaiter's own sinks.**

## Why

- The sinks are the awaiter's: inside a capture `let x = await $h` binds what `let x = !{ … }` would, or fails as it would when the output is over the cap (`Sink::lose` replays the loss with the bytes), and under `2> f` the stderr goes to `f`.
- The ending is the block's: a value returned, an error raised as it stands, an `exit` or a stop re-raised, a panic resumed. A handle carries its block's grade, `await : Handle^ε α → F^ε α`.
- A stop of the awaiter's scope unwinds the wait and claims nothing; the worker stays awaitable.
- A loss goes with the bytes, and whoever is given a prefix is told: a buffer counts it, and a note on stderr reaches stderr itself, a watched worker's lines and a terminal; the null device keeps nothing. A file or a pipe cannot tell, so there the equation fails aloud: the replay of a block that returned ends in a failure. A block that did not return keeps its own ending, which is failure enough. The note is written in every case, since a pipeline or a `try` may set the failure aside.
- The equation excludes what an inline run cannot share or have: shell state the block set (`cd`, `within [env:]`, status), the interleaving of stdout with stderr, the audit trail, which goes to the gather that owns the worker ([[design/audit|audit]]), and a cancelled or timed-out ending. A block that spawns joins its children before it settles ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]).

## Where

- `await_handle`, `join`, `exact` and `first_ready` (`core/src/shell/concurrency/join.rs`); `Sink::lose`, whether a destination can tell (`core/src/io/sink.rs`); `End::into_settled` (`core/src/shell/runtime/flow.rs`).
- Tests: `tests/run/builtins/await-exact.ral`; `a_workers_failure_is_one_record_to_every_observer`, `a_stopped_waiter_takes_no_result`, `await_fails_where_a_cut_cannot_be_told` (`core/src/shell/builtins/concurrency/tests.rs`).

## See also

[[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]], [[internals/workers|workers]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.3.
