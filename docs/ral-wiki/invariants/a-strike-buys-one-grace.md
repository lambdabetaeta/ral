# A strike buys one grace

**A shield masks every stop but an abort only until the earliest strike above it plus the grace, so every cleanup of one unwinding ends by one instant.**

## Why

- A stop is level-triggered, so a cleanup entered on a stop would be stopped at its first poll and could run no command, pipeline or loop; the shield lets it run.
- The budget runs from the earliest strike on the chain, capped by the nearest enclosing shield's grace. A grace counted from each cleanup's start would let nested or successive cleanups multiply the bound.
- `Aborted` passes every shield: a defect is not negotiated with.

## Where

- `Scope::shielded` caps the grace by the enclosing shield; `resolve` admits from above only `Aborted`, or anything once `since + grace` has passed (`core/src/process/cancel.rs`).
- Pinned by `nested_cleanups_share_one_grace`, `successive_cleanups_share_one_grace` and `an_abort_passes_a_cleanup` (`core/src/shell/run/tests.rs`).

## See also

[[decisions/261111_a-guard-acquires|a guard acquires]], [[internals/cancellation|cancellation]], [[invariants/cancellation-is-monotone|cancellation is monotone]].
