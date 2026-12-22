# A cancel reaches what its target started

**A cancel reaches everything born under the scope it strikes and nothing born elsewhere: cancelling a worker cancels its children, and a run's wall or interrupt never reaches a session worker.**

## Why

- Cancellation is read off a scope tree, so what a cancel reaches is fixed by where a birth hangs: under its cradle's `under`. A gather's children hang under the scope current at the gather's entry, a worker's children under the worker's own node, and a session worker under the durable session root, beside the anchor each run's frame nests under.
- So `cancel $h` strikes `$h`'s node and reaches its children and theirs. A run's wall or foreground interrupt strikes the run's frame and reaches that run's gathers' children, never a session worker; a cancel of the root or of the worker's own node does.
- A foreground stop that unwinds an `await` leaves the awaited worker running and still awaitable.

## Where

- `WorkerParent::owning` and `WorkerParent::loose` (`core/src/shell/concurrency/group.rs`); `spawn_child` (`core/src/shell/concurrency/birth.rs`).
- The run's wall is `arm_lifetime` over the run's foreground scope (`core/src/process/deadline.rs`, armed in `core/src/shell/run.rs`); `SessionScope` is the session root (`core/src/process/cancel.rs`).
- Tests: `cancelling_a_worker_cancels_its_children`, `a_session_worker_outlives_its_run_but_not_its_session`, `a_gathers_child_ends_with_the_run`, `a_stopped_waiter_takes_no_result` (`core/src/shell/builtins/concurrency/tests.rs`); `the_wall_names_the_workers_that_survived_it` (`exarch/src/agent/shell/tests.rs`).

## See also

[[internals/cancellation|cancellation]], [[internals/workers|workers]], [[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]], [[decisions/260706_signals-are-causes|signals-are-causes]]; `docs/SPEC.md` §11.1.
