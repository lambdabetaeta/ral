# A writer failure cuts the exarchate

**The first writer failure is sticky and cuts the entire exarchate without deciding a close or report.**

## Why

- After an encoding, append, sync, lock panic or live evidence-read failure, no participant can rely on further recording or certification, including births racing the failure.
- `Unavailable::Ended` is not a writer fault, and a live refusal by `Line::apply` cuts only the implicated roots. A line already certified stays certified.

## Where

- `Exarchate::{latch, fail, health}` (`exarch/src/exarchate/state.rs`) and `FirstFailure::{bind_root, latch}` (`core/src/process/first_failure.rs`).
- Tests: `a_partial_write_sets_the_exarchate_fault_and_poison_does_not_replace_it`, `a_failed_sync_is_sticky_but_a_certified_line_stays_certified` (`exarch/src/exarchate/emitter/tests.rs`); `a_writer_failure_cuts_even_independent_roots_and_freezes_the_view` (`exarch/src/tui/app/tests.rs`); `a_live_evidence_read_failure_latches_the_writer_without_appending_repair` (`exarch/src/exarchate/agent_log/tests/dispatch.rs`).

## See also

[[every-open-helper-belongs-to-its-parents-current-epoch]], [[no-outside-action-outruns-its-sync]], [[internals/session-record|session-record]].
