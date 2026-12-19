# An iterating builtin polls per element

**`fold-lines` polls cancellation before each step and `range` once per chunk; the prelude's list combinators poll at the β-step of their recursion.**

## Why

- Two lines can come from the same buffer with no intervening read to notice a stop; `fold-lines` polls before each line so cancellation stops before decoding or allocating the next line, before the callback runs.
- `range` has no callback. A poll on every push would dominate the work.
- `each` and `fold` recur even when the callback is native, and `Stack::enter` polls when a native runs saturated, as `Stack::next_arg` does for every argument a λ or native takes, so the evaluator already polls.

## Where

- `core/src/shell/builtins/collections.rs`: `builtin_fold_lines` polls before each line; `builtin_range` polls every `INTERRUPT_POLL_CHUNK` steps. Pinned by `fold_lines_polls_cancellation_between_lines`, `long_range_polls_past_the_chunk` and `short_range_pays_no_poll`.
- `core/src/shell/evaluator/machine.rs`: `Stack::next_arg` polls when a λ or a builtin takes a `Frame::Arg`, and `Stack::enter` polls when a native runs saturated. `map_polls_cancellation_with_a_native_callback` pins entry under a pending stop; `map_stops_between_elements` raises the stop in the first callback.

## See also

[[internals/cancellation|cancellation]], [[internals/evaluator-machine|the machine]].
