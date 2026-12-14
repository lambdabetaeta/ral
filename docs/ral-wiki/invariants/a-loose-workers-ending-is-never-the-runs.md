# A loose worker's ending is never the run's

**A loose session worker's ending is observed only by an explicit eliminator: a returning last run waits for it and replays its bytes but drops its ending, and a halting run takes it down.**

## Why

- A worker born under no gather belongs to the session, and a session answers for its workers' lifetime, never their failure; so its failure, exit, stop or panic cannot become the run's.
- Taking loose workers down on return would make `spawn { write-report }; echo done` a race with silent data loss. The wait gives the program a stable lifetime without making an independent worker a success condition.
- The wait applies only to a run that asks for it (`Run.last`, set by the ral batch) and only when its body returned. It claims each unclaimed session worker in birth order, writes stdout then stderr, and keeps the script's own value and status.
- A halt (`exit`, an uncaught failure, a stop, a panic) skips the wait, and dropping the session's roster takes the workers down. A cancel or a failed replay during the wait can halt the run; a worker's ending cannot.

## Where

- `outlive` (`core/src/shell/builtins/concurrency/eliminate.rs`), called from `run_framed` after a successful body (`core/src/shell/run.rs`); `Roster`'s `Drop` runs `cancel_all` (`core/src/shell/runtime/state/workers.rs`).
- Tests: `a_last_run_drops_its_loose_workers_endings`, `a_halting_last_run_does_not_wait`, `a_run_that_is_not_last_does_not_wait` (`core/src/shell/run/tests.rs`); `a_returning_script_waits_for_its_loose_worker`, `a_failing_loose_worker_leaves_no_trace`, `an_exit_takes_a_running_loose_worker_down` (`ral/tests/integration/cli/workers.rs`).

## See also

[[design/endings|endings]], [[internals/workers|workers]], [[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.1, §11.4.
