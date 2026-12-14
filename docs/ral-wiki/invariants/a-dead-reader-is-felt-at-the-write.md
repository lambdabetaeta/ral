# A dead reader is felt at the write

**No observed pipeline writer sees EPIPE: the collector holds each interior edge's read end, and a writer whose reader is gone is stopped at its next write as reader-gone.**

## Why

- With a second read end always open, neither SIGPIPE nor a write error can reach the writer, so its own signal disposition never decides its pipeline's verdict.
- The stop is a reader-gone stop naming the writing stage's node, so no `try` in the stage sees it and the collector consumes it ([[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]]).
- A stage that never writes again is never stopped.
- **Exception.** The hold is released when the writer's observation completes and before a forced end joins its stage; a thread stage still blocked writing then fails on the broken pipe, which is harmless because a forced end has no verdict to protect.

## Where

- `HeldEdge` holds the duplicate read end, and `StageHandle` drops it before its stage joins (`core/src/shell/exec/pipeline/route.rs`, `stage.rs`).
- A thread stage's `Sink::Pipe` judges the edge after each chunk it lands (`core/src/io/sink.rs`). An external's write is heard by the sentinel, which emits `Wrote` (`sentinel.rs`), and `step` answers with `KillStage` (`collect.rs`).
- Pinned in `collect/tests.rs` by `a_write_to_a_dead_edge_kills_its_writer` and `a_try_in_a_stage_cannot_see_its_reader_gone_stop`; the sentinel's own test `the_sentinel_drains_past_its_cue_until_the_hold_is_dropped` pins the exception.

## See also

[[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]], [[internals/pipeline-execution|pipeline-execution]], [[internals/pipeline-collector|pipeline-collector]].
