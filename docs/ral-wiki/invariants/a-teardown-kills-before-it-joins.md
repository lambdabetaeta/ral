# A teardown cancels before it joins

**Before a blocking join, a teardown cancels the work it owns; an Exarch teardown retires resources without deciding a close or report.**

## Why

- A surviving descendant can keep a pump or a join open; the pipeline collector kills the owned groups before joining pumps.
- An agent's orderly close seals on append and is certified before cancellation and joins; a cut seals in memory and needs no certification. Retirement failures are terminal evidence, not durable replies.

## Where

- `CollectState::cancel_all` and `Drop for CollectState` (`core/src/shell/exec/pipeline/collect.rs`); `finish` (`exarch/src/agent/spawn.rs`), `Agent::teardown` (`exarch/src/agent/attend.rs`) and `Drop for Agent` (`exarch/src/agent/build/lifecycle.rs`).
- Tests: `a_descendant_holding_the_pipe_does_not_hold_the_run` (`core/src/shell/exec/pipeline/collect/tests.rs`), `the_root_cut_cancels_both_helpers_before_the_first_join` (`exarch/src/agent/nursery/tests.rs`), `a_post_close_engine_failure_is_unrecorded_but_reaches_died_and_the_join` (`exarch/src/agent/attend/tests/lifecycle.rs`).

## See also

[[internals/pipeline-collector|pipeline-collector]], [[internals/cancellation|cancellation]], [[an-engine-is-replaced-only-over-a-certified-end]], [[a-report-accompanies-the-debt-it-settles]].
