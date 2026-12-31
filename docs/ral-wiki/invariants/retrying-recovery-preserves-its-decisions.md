# Retrying recovery preserves its decisions

**Every prefix of a recovery batch is a valid log, and resuming from it with the same effective inputs converges on the same facts without duplicating recorded effects.**

## Why

- Each line consumes what caused it: a close ends a life, a fire advances or retires a booking, an opening imports its posts, a stage leaves a seed that the next resume reserves under the same ID.
- Lost helpers are closed first, then survivors settle highest ID first, so a parent's opening imports its helpers' reports.
- With other inputs, a helper reopened in a prefix may be closed by the next resume: the same rule applied again.

## Where

- `recover::{admit, plan}` and `Recovery::commit` (`exarch/src/record/recover.rs`); `Draft::push` (`exarch/src/record/log.rs`), which accepts each planned line as the live append would.
- Witnesses: `every_prefix_of_the_recovery_batch_converges` (`exarch/src/exarchate/agent_log/tests/repeat.rs`), `retries_at_truncation_and_after_the_sync_preserve_recovered_facts` (`exarch/src/host/tests/crash.rs`).

## See also

[[the-record-only-grows]], [[a-report-accompanies-the-debt-it-settles]], [[restart-is-not-input]].
