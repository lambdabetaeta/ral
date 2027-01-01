# A panic leaves the shell as its run found it

**Whoever changes the shell for the extent of a body puts it back on unwind too, never only by straight-line code after the body, so a caught panic leaves the shell at the run's entry checkpoint.**

## Why

A panic has no continuation, so nothing is unwound frame by frame, and some go on with the same `Shell` after catching one: a worker flushes its streams, a native may call `Shell::run`, and a host may catch a panic around `with_layer`, `with_capture` or `apply`. A restore that a panic can skip leaves them a half-applied context: a leaked grant layer, foreign streams, a fired cancel scope. Recovery is core's: no snapshot crosses the engine protocol and no host cooperates.

## Where

- `Machine::run` keeps, as it starts, the register, the cwd, and whether a trail is open and its capture policy. It puts the register back however it ends; on a panic also the rest, and it drops its stack, so `Drop` unlinks staged files and stops a gather's workers. What an open trail has observed stays, and one opened since is closed (`core/src/shell/evaluator/machine.rs`).
- `Shell::with_control`, `Shell::with_layer` and `evaluate_closed` put back on a return and a panic alike, through one helper that holds the `catch_unwind` (`core/src/shell/runtime/state/`, `core/src/shell/load.rs`).
- `Shell::run_here` restores `env`, the cwd, the ambient, `args` and the binding ledger from its checkpoint after a panic (`core/src/shell/run.rs`). The `Mooring` is a local of the run's stack frame and needs no restore.
- Pinned by `a_panic_leaves_the_shell_as_the_machine_found_it` (`core/src/shell/evaluator/machine.rs`), `panicking_run_reports_panic_and_rolls_back` (`core/src/shell/run/tests.rs`), `handler_self_mask_survives_panic_mid_body` (`core/tests/integration/api/session.rs`), `with_layer_pops_its_layer_on_unwind` (`core/src/shell/runtime/state/tests.rs`) and `worker_panic_preserves_completed_bindings_and_clean_context` (`exarch/src/agent/shell/tests.rs`).

## See also

[[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]], [[internals/a-run-end-to-end|a-run-end-to-end]].
