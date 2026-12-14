# A try never sees a stop

**`try`, `?`, `attempt`, `retry` and `succeeds` catch failures only; a stop, an exit and a panic pass them.**

## Why

- A cancellation is level-triggered: if a handler could catch it, the handler would run until its first poll raised the same condition again, and Ctrl-C or a wall would be laundered into a value.
- `attempt`, `retry` and `succeeds` are prelude functions over `try`, so the rule holds for them by construction; `M ? N` is `try M { |_| N }`.
- A stop is an escape with an owner ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters are handlers for poll]]); only that owner consumes it.

## Where

- `Frame::Try` in `unwind` hands an error to the handler and returns any `Break::Escape` unchanged (`core/src/shell/evaluator/machine.rs`).
- Pinned by `a_try_cannot_see_a_stop`, `an_audit_passes_a_stop`, `a_fallback_passes_a_stop` (`core/src/shell/run/tests.rs`) and `sigint_is_not_caught_by_try`, `a_closed_stdout_is_not_caught_by_try` (`ral/tests/integration/cli/signals.rs`).

## See also

[[internals/cancellation|cancellation]], [[design/failure|failure]], [[invariants/cancellation-is-monotone|cancellation is monotone]].
