# A dead reader is felt at the write

**Reader exit alone never cuts a pipeline writer: the collector holds the read end and requires write evidence.**

## Why

- The held reader keeps a live writer from taking SIGPIPE or EPIPE merely because its reader stage ended.
- A stage can finish on its own account without attempting another write.

## Where

- `HeldEdge` and `StageHandle` (`core/src/shell/exec/pipeline/route.rs`, `stage.rs`) retain the read end through observation or until forced drop.
- `write_sliced` (`core/src/io/sink.rs`) judges managed attempts; `sentinel::listen` and `step` (`core/src/shell/exec/pipeline/sentinel.rs`, `collect.rs`) turn a byte past the snapshot into a cut request for a live writer.
- `sink.rs`: `a_full_dead_edge_stops_a_blocked_write`; `core/src/io/child/tests.rs`: `a_drain_strikes_the_stage_even_though_it_discards_the_dead_write_result`.
- `sentinel.rs`: `the_sentinel_excludes_the_pending_prefix`, `the_sentinel_drains_past_its_cue_until_the_hold_is_dropped`, `a_dropped_hold_ends_the_sentinel_though_a_writer_stays`; `collect/tests.rs`: `a_write_to_a_dead_edge_cuts_its_writer_unless_it_was_filed`.

## See also

[[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]], [[internals/pipeline-execution|pipeline-execution]], [[internals/pipeline-collector|pipeline-collector]].
