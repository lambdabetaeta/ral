# A teardown kills before it joins

**A teardown kills everything it launched before it joins anything that can block, so no surviving descendant can hold a join open.**

## Why

- A descendant that outlives its stage keeps the stage's output pipe open, and no join on the pump that reads it returns while it does.
- So filing a stage's end joins nothing; pumps are joined at settlement, after the kill. A collector dropped mid-flight kills and joins no pump at all.
- The only waits before the kill are bounded waits for events (the grace after the grace signal, a shielded cleanup's grace), never a join of a pump or a child.

## Where

- `CollectState::cancel_all` and `Drop for CollectState` run `kill_live` before any pump join (`core/src/shell/exec/pipeline/collect.rs`); `Drains::join_under` kills the owned group once when a cause ends the join (`core/src/io/child.rs`).
- Pinned in `core/src/shell/exec/pipeline/collect/tests.rs` by `a_descendant_holding_the_pipe_does_not_hold_the_run`, `a_pipelines_pump_survivor_does_not_hold_the_run` and `a_collector_dropped_short_of_observation_kills_the_group`. No test fixes the order itself, only that a survivor holding a pump's pipe cannot hold the run.

## See also

[[internals/pipeline-collector|pipeline-collector]] (the teardown order), [[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[internals/cancellation|cancellation]].
