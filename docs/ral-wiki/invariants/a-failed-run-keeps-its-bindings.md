# A failed run keeps its bindings

**A failed top-level run undoes nothing: every binding and effect that landed before the failure stands; only a panic restores the run's entry checkpoint.**

After a failed run of `let before = 1`, `failing-command`, `let after = 2`, `before` stays bound and `after` does not exist (`docs/SPEC.md` §14.4). A raise, a wall, an `exit` and a non-zero command status all end the run the same way and leave the session as it stood.

## Why

- A run's effects (subprocesses, files written, spawned workers) are irreversible and unjournalled. Reverting the `let`s while a written file stays on disk makes a name vanish while its effect persists.
- An agent that believes its bindings were discarded replays the script and repeats its effects, so exarch's failure text states what stands ([[map/exarch/shell-eval|shell-eval]]). Transactional runs are rejected in [[design/failure|failure]].

## Where

- `run_phrases` (`core/src/shell/evaluator.rs`) writes each `let` into `shell.env` as its `Define` lands and stops at the first halt without touching what landed.
- `Shell::run_here` (`core/src/shell/run.rs`) checkpoints `env`, the cwd, the ambient, `args` and the binding ledger that annotates `env` at entry, and restores them together only after a panic; no ral-level failure reaches that arm ([[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]]).
- Pinned by `top_level_partial_effects_persist_on_error` (`core/tests/integration/api/session.rs`), `run_phrases_halts_but_keeps_defines_made_before_the_halt` (`core/src/shell/evaluator.rs`), `mid_script_wall_keeps_the_bindings_that_landed` and `panicking_run_reports_panic_and_rolls_back` and `a_panicked_run_leaves_no_large_binding_notice` (`core/src/shell/run/tests.rs`), `tool_call_partial_effects_persist_on_error` (`exarch/src/shell_eval/tests.rs`).

## See also

[[internals/a-run-end-to-end|a-run-end-to-end]], [[design/endings|endings]].
