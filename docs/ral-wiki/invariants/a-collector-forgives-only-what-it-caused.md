# A collector forgives only what it caused

**A pipeline collector consumes a stage's stop or death only when its own act caused it — a kill it sent or the reader-gone stop at that stage's write — and every other halt is the verdict.**

## Why

- The collector is the one writer of a stage's own scope node, and a stop is owned by the node it struck. A stop naming a stage's node is therefore the collector's own doing; a stop naming any other node belongs to a collector or scope above and is forwarded.
- An external has no node, so its name is the cause the collector recorded as sent: a death by that cause is forgiven, the same death with nothing sent is the program's own failure, and a cause in force that the collector did not send is not forgiven.
- A recorded exit status is never rewritten, so forgiveness cannot hide a failure the program reached on its own account.

## Where

- `StageObservation::names` and `forgiven` for a thread stage, and `ExternalEnd::observe` through `WaitOutcome::cancelled_by` for an external (`core/src/shell/exec/pipeline/collect.rs`).
- Pinned in `collect/tests.rs` by `a_stage_kill_is_forgiven_by_sent_and_kept_without_it`, `a_reader_gone_writer_is_forgiven_by_its_name`, `a_foreign_reader_gone_is_forwarded` and `an_armed_stage_that_ends_interrupted_is_kept`.

## See also

[[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]], [[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]], [[internals/pipeline-collector|pipeline-collector]], [[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]].
