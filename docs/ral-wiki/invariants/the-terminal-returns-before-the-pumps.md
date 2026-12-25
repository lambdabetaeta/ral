# The terminal returns before the pumps

**The terminal is reclaimed as soon as its tenants are dead, before any output pump is joined.**

## Why

- A pump outlasts its tenant for as long as a descendant holds the pipe, and the shell must not sit in a background process group meanwhile: its next terminal read would fail, and a key pressed then would reach only the stragglers in the tenant's group, never ral, so nothing could interrupt the join.
- Back in the foreground ral hears the key, strikes a cause on the run's node, and the join kills the group.
- The order does not depend on a cause: under a cause the later join only gains a kill of the owned group.

## Where

- `CollectState::settle_lone` reclaims the terminal hold first, then settles the domain and pumps (`drained`); `CollectState::vacate` does the same for a pipeline, before its anchor ends and the stages are folded, once no stage is live (`core/src/shell/exec/pipeline/collect.rs`).
- Pinned by `a_lone_foreground_childs_terminal_cancellation_precedes_drain_joins` and `a_pipelines_terminal_returns_before_its_pumps_are_joined` (`collect/tests.rs`).

## See also

[[invariants/a-teardown-cancels-before-it-joins|a-teardown-cancels-before-it-joins]], [[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]] (a failed start), [[internals/signals-and-gestures|signals-and-gestures]] (how a key is attributed), [[internals/pipeline-collector|pipeline-collector]].
