# An iterating builtin polls per element

**A builtin that iterates polls cancellation itself, once per element (`range` once per chunk of steps), because a native callback and a native loop reach no evaluator poll.**

## Why

- The evaluator polls at step boundaries, a lambda's β-step included. A callback that is a builtin of full arity runs natively with no step, and `range` iterates with no callback at all, so without its own poll a combinator would finish regardless of a pending cancel.
- An exarch tool-call timeout cancels the scope, so whether it is honoured is whether the running code polls.
- `range` does one push per step, which an unconditional poll would dominate, so it polls every `INTERRUPT_POLL_CHUNK` steps and a span shorter than the chunk pays nothing.

## Where

- `call` runs `shell.poll()` before `apply` for `each`, `map`, `filter` and `sort-list-by`; `fold` polls per element; `range` polls every `INTERRUPT_POLL_CHUNK` steps (`core/src/shell/builtins/collections.rs`).
- Pinned by `long_range_polls_past_the_chunk` and `short_range_pays_no_poll` (same file). `map_polls_cancellation_within_its_loop` and its siblings drive a lambda callback, whose β-step also polls, so they do not isolate the builtin's own poll.

## See also

[[internals/cancellation|cancellation]], [[internals/evaluator-machine|the machine]].
