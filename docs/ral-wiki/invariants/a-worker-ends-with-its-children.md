# A worker ends with its children

**A gather ends with its children: on return it joins each unclaimed child in birth order, on halt it cancels them, and either way it drains every accepted child within the cleanup grace.**

## Why

- A worker's body is a gather, so a worker ends only after the workers born inside it.
- A block that starts workers has not finished until they have, so `await` of a worker stays its block run here ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]). Cancelling on return would silently lose `spawn "all" { spawn "a" {…}; spawn "b" {…} }`.
- Enrolment closes before the join, so a late birth from a stage thread still unwinding is cancelled and refused; a panic cancels the children on `Drop`, without waiting.
- The drain is cooperative: a child that ignores cancellation outlives its gather by at most the grace.

## Where

- `exit_brood` (`core/src/shell/builtins/concurrency/birth.rs`), the one exit rule `Frame::Gather` and a worker's base share; `BroodGuard` and its `Drop` (`core/src/handle/brood.rs`).
- Tests: `gather_exit_join_panic_cancels_remaining_siblings_top_level_and_nested`, `a_walled_gather_drains_its_children_within_the_grace`, `a_halting_gather_drains_its_children_within_the_grace`, `a_gather_childs_failure_is_the_gathers` (`core/src/shell/builtins/concurrency/tests.rs`).

## See also

[[internals/workers|workers]], [[decisions/261020_gather|gather]], [[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]], [[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]], [[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]]; `docs/SPEC.md` §11.3.
