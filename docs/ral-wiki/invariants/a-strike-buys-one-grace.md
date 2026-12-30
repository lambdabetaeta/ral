# A strike buys one grace

**A shield masks every stop but an abort only until the earliest strike above it plus the grace, so every cleanup of one unwinding ends by one instant.**

## Why

- A stop is level-triggered, so a cleanup entered on a stop would be stopped at its first poll and could run no command, pipeline or loop; the shield lets it run.
- The budget runs from the earliest strike on the chain, capped by the nearest enclosing shield's grace; a signal strikes a scope when it is first read there. A grace counted from each cleanup's start would let nested or successive cleanups multiply the bound.
- `Aborted` passes every shield: a defect is not negotiated with.

## Where

- `Scope::shielded` caps the grace by the enclosing shield; `resolve` admits from above only `Aborted`, or anything once `since + grace` has passed (`core/src/process/cancel.rs`).
- Pinned by `a_strike_buys_one_grace_shared_by_every_shield`, `an_abort_passes_a_cleanup` (`core/src/shell/run/tests.rs`) and `a_signals_grace_runs_from_its_first_reading` (`core/src/process/cancel.rs`).

## See also

[[internals/cancellation|cancellation]], [[invariants/cancellation-is-monotone|cancellation is monotone]].
