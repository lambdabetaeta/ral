# A loose worker's ending is never the run's

**A worker born under no gather belongs to the session, and its ending reaches a program only through an explicit eliminator; a batch script is a gather, so it has no loose worker.**

## Why

- A session answers for its workers' lifetime, never their failure: at the REPL's prompt and in an agent's session workers outlive a command on purpose, so a failure, exit, stop or panic in one cannot become a run's.
- A script has nothing after it that could await a worker. Ending it over one would make `spawn { write-report }; echo done` a race with silent data loss, and ignoring a failure would report success for work that failed. So a script follows the gather's rule ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]): a return joins in birth order and takes the first failure, a halt cancels and drains.

## Where

- `gathered` (`core/src/shell/concurrency/birth.rs`), which a worker's body and `run_framed` under `Run.last` (the ral batch's script) both run; `WorkerRegistryHandle`'s `Drop` runs `cancel_all` (`core/src/shell/concurrency/registry.rs`).
- Tests: `a_last_run_ends_as_the_worker_nothing_awaited_did`, `a_last_run_takes_the_first_born_failure_and_stops_the_rest`, `a_halting_last_run_ends_as_it_halted_whatever_its_workers_did`, `a_wall_ends_a_last_runs_wait`, `a_run_that_is_not_last_does_not_wait` (`core/src/shell/run/tests.rs`); `a_worker_nothing_awaited_fails_the_script_after_its_bytes`, `a_failing_script_ends_with_its_own_failure` (`ral/tests/integration/cli/workers.rs`).

## See also

[[design/endings|endings]], [[internals/workers|workers]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.1.
