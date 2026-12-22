# A collector forgives only what it caused

**A pipeline collector forgives a thread stop by its own stage's node, or an external death by the cause it sent.**

## Why

- The pipe sink's delegated strike changes who can raise `ReaderGone`, not who consumes the stop.
- An external has no stage node; a matching death without a sent cause is not evidence for forgiveness.
- A filed exit status is not rewritten by a cut.

## Where

- `StageObservation::names`, `StageEnd::settle`, and `ExternalEnd::observe` through `WaitOutcome::cancelled_by` (`core/src/shell/exec/pipeline/collect.rs`).
- `collect/tests.rs`: `an_externals_death_is_charged_to_whoever_sent_it` and `a_collector_consumes_only_the_stops_that_name_its_stages`.

## See also

[[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]], [[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]], [[internals/pipeline-collector|pipeline-collector]], [[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]].
