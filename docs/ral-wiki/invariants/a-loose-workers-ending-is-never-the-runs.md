# A loose worker's ending is never the run's

**A loose session worker's ending is observed only by an explicit eliminator: a returning last run waits for it and replays its bytes, a halting run takes it down, and a last run tells stderr of an unclaimed failure without making it the run's.**

## Why

- A worker born under no gather belongs to the session, and a session answers for its workers' lifetime, never their failure; so its failure, exit, stop or panic cannot become the run's.
- Taking loose workers down on return would make `spawn { write-report }; echo done` a race with silent data loss. The wait gives the program a stable lifetime without making an independent worker a success condition.
- The wait applies only to a run that asks for it (`Run.last`, set by the ral batch) and only when its body returned. It claims each unclaimed session worker in birth order, writes stdout then stderr, and keeps the script's own value and status.
- A failure nobody claimed is still news, so a last run writes one note for it: an error, a panic or a nonzero `exit`, not a stop. The note is not an observation: value and status are untouched, and an unwritable note is ignored.
- A halt (`exit`, an uncaught failure, a stop, a panic) skips the wait, and dropping the session's roster takes the workers down. Short of a panic, the halting run first claims the workers that have already ended, without waiting, and tells of their failures, since one may be the cause of the halt; their bytes are not replayed. A cancel or a failed replay during the wait can halt the run; a worker's ending cannot.

## Where

- `outlive` and `tell_ended` (`core/src/shell/concurrency/join.rs`), called from `run_framed` after a successful body and on a halt (`core/src/shell/run.rs`); `WorkerRegistryHandle`'s `Drop` runs `cancel_all` (`core/src/shell/concurrency/registry.rs`).
- Tests: `a_last_run_tells_of_each_loose_worker_that_failed`, `a_halting_last_run_tells_of_a_loose_worker_that_had_failed`, `a_cut_wait_tells_of_a_loose_worker_that_had_failed`, `a_last_run_tells_nothing_of_a_claimed_worker`, `a_halting_last_run_does_not_wait`, `a_run_that_is_not_last_does_not_wait` (`core/src/shell/run/tests.rs`); `a_returning_script_waits_for_its_loose_worker`, `a_failing_loose_worker_is_told_after_its_bytes`, `a_failing_script_tells_of_its_failed_worker_first`, `a_closed_stderr_leaves_the_status_alone`, `an_exit_takes_a_running_loose_worker_down` (`ral/tests/integration/cli/workers.rs`).

## See also

[[design/endings|endings]], [[internals/workers|workers]], [[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.1, §11.4.
