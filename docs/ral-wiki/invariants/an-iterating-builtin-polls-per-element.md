# An iterating builtin polls per element

**`fold-lines` polls cancellation before each step and `range` once per chunk; the prelude's list combinators poll at every step, as any ral code does.**

## Why

- Two lines can come from the same buffer with no intervening read to notice a stop; `fold-lines` polls before each line so cancellation stops before allocating the next value and running the callback.
- `range` has no callback. A poll on every push would dominate the work.
- `each` and `fold` recur in ral even when the callback is native, and the machine polls before each computation and each native's body.

## Where

- `core/src/shell/builtins/collections.rs`: `builtin_fold_lines` polls before each line; `builtin_range` polls every `INTERRUPT_POLL_CHUNK` steps. Pinned by `fold_lines_polls_cancellation_between_lines` and `range_polls_past_a_chunk_and_not_before`.
- `Stack::eval` (`core/src/shell/evaluator/machine.rs`) and `run_native` (`core/src/shell/evaluator/call.rs`). `an_application_polls_cancellation` pins both under a pending stop; `map_polls_cancellation_between_elements` raises the stop in the first callback.

## See also

[[internals/cancellation|cancellation]], [[internals/evaluator-machine|the machine]].
