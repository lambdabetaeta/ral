# A panic leaves the shell as its run found it

**Everything a run or one of its frames installs on the shell is restored on unwind, never only by straight-line code after the body, so a caught panic leaves the shell at the run's entry checkpoint.**

## Why

`Shell::run_under` catches the panic and the same `Shell` serves the next run, so a restore a panic can skip leaves that run a half-applied context: a leaked grant layer, foreign streams, a fired cancel scope. A Rust panic is not a ral escape and has no continuation, so `env`, `context` and the binding ledger that annotates `env` are not unwound frame by frame but reset together to the checkpoint taken at entry. Recovery is core's: no snapshot crosses the engine protocol and no host cooperates.

## Where

- The run's loan (byte streams, cancel scope and call-site register) is `IoLoan`, restored by `impl Drop for IoLoan`; `Shell::run_under` restores `env`, `context` and the binding ledger from its checkpoint after a panic (`core/src/shell/run.rs`). The `Mooring` is a local of the run's stack frame and needs no restore.
- Frames the machine installs (capture, redirect, handler unmask, `within`, grant layer, scopes) are undone by `Frame::abandon`, which `Machine::run` walks over the whole stack under `catch_unwind` before resuming the unwind (`core/src/shell/evaluator/machine.rs`).
- Outside the machine, `Shell::at_site` restores the dispatch site and `Shell::with_layer` pops its grant layer under `catch_unwind` before resuming the unwind (`core/src/shell/runtime/state/`).
- Pinned by `panicking_run_reports_panic_and_rolls_back` (`core/src/shell/run/tests.rs`), `panic_abandons_interleaved_call_site_and_computational_frames` (`core/src/shell/evaluator/machine.rs`), `handler_self_mask_survives_panic_mid_body` (`core/tests/integration/api/session.rs`), `at_site_restores_the_site_on_unwind` and `with_layer_pops_its_layer_on_unwind` (`core/src/shell/runtime/state/tests.rs`) and `worker_panic_preserves_completed_bindings_and_clean_context` (`exarch/src/agent/shell/tests.rs`).

## See also

[[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]], [[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]], [[internals/a-run-end-to-end|a-run-end-to-end]].
