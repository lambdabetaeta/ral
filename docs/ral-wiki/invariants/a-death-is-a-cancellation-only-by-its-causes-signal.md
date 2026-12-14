# A death is a cancellation only by its cause's signal

**A child's death is a cancellation iff it died by the signal of a cause in force on its scope; with no cause in force every death is the child's own.**

- `WaitOutcome::cancelled_by(cause)` returns the cause iff the death's signal is in `signals_of(cause)`: the cause's grace signal, its key, and the `SIGKILL` that ends every teardown. On Windows the deaths are the exit codes ral's kill and a console event leave.
- The cause is the strongest in force on the current scope when the death is observed, not only what ral sent; under a shield a key the tenant heard is no cause and the death stays a failure.
- No death mints a cause: a `SIGINT` death with no cause in force, or with only a weaker cause such as `TimedOut`, is `` `signaled 2 ``. A signal outside the cause's set, a `SIGSEGV` under any cause included, stays the child's own, and an exit of `128 + n` is an exit, never a signal.

## Why

A death read as its own cause would raise a cancellation off no scope, and a child could defeat its caller's `try` by killing itself ([[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]]).

## Where

- `WaitOutcome::{death, cancelled_by}` in `core/src/process/outcome.rs`; `signals_of` in `core/src/process/signal.rs`.
- Pinned by `a_death_by_a_causes_signal_is_the_causes`, `a_death_off_the_causes_teardown_stays_a_signal` and `a_death_is_a_cancellation_only_by_a_cause_in_force` in `core/src/process/outcome.rs`.

## See also

[[internals/cancellation|cancellation]], [[internals/signals-and-gestures|signals-and-gestures]], [[invariants/cancellation-is-monotone|cancellation-is-monotone]].
