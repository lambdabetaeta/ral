# A collector forgives only what it caused

**A pipeline collector forgives a thread stop by its own stage's node, or an external death by the cause it sent.**

## Why

- The pipe sink's delegated strike changes who can raise `ReaderGone`, not who consumes the stop.
- An external has no stage node; a matching death without a sent cause is not evidence for forgiveness.
- A filed exit status is not rewritten by a cut.

## Where

- `StageObservation::names`, `StageEnd::settle`, and `ExternalEnd::observe` through `WaitOutcome::cancelled_by` (`core/src/shell/exec/pipeline/collect.rs`).
- `collect/tests.rs`: `a_stage_kill_is_forgiven_by_sent_and_kept_without_it`, `a_reader_gone_writer_is_forgiven_by_its_name`, `a_foreign_reader_gone_is_forwarded` and `an_armed_stage_that_ends_interrupted_is_kept`.

## See also

[[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]], [[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]], [[internals/pipeline-collector|pipeline-collector]], [[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]].
