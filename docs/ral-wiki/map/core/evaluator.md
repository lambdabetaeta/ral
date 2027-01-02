---
generated_at_commit: 89ecf3018
generated_at_date: 2027-01-02
covers_paths: [core/src/shell/evaluator.rs, core/src/shell/evaluator/]
---

# Map: core / evaluator

**`core/src/shell/evaluator/` is a CEK machine over checked CBPV IR: a configuration ⟨M, ρ, ψ | K ; S⟩ is a computation closure in a dynamic context over a stack, and the live `Shell` holds `ψ` and `S`.** The machine's rules are told in [[internals/evaluator-machine|evaluator-machine]]; the IR partition it interprets is [[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]].

- `evaluator.rs` — phrase-level entry.
  - `run_phrases(top, env, mode, mooring, shell)` readmits `top.admits` against `env`, then runs each `Phrase` as its own machine; a landed `Define` extends `PhraseRun::env`, so earlier definitions survive a later failure. `Mode::Session` also writes bindings to the shell and its lease ledger; `Mode::Local` does not.
  - `apply(val, args, mooring, shell)` is the public entry for `fold-lines`, host builtins and hooks. `with_capture` is re-exported from `shell::exec::capture`.
- `evaluator/machine.rs` — `Machine { comp, env, stk }`, `Stack<'m>` (the cells and a borrow of the run's `Mooring<'m>`), `Elim` (an argument or a resumed frame), `Frame`, and its methods: `step` (one rule on the closure `M` under `ρ`), `left` and `room`, `resume` (the one loop delivering a value or failure to K, putting the frame's `ψ` back first), `next_arg` (a `λ` or builtin takes the argument on top) and `enter` (force a thunk or builtin on arguments).
  - `evaluate` runs ⟨M, ρ | ε⟩; `apply` is `enter` on an empty stack, so a host supplies every argument; both are `pub(crate)`.
  - `spawn`, beside `evaluate`, is the `CompKind::Spawn` arm: it refuses an untitled `spawn` under `TitlePolicy::Required` and hands `shell::concurrency::spawn_child` the `apply` of its block ([[map/core/shell-state|shell-state]], [[internals/workers|workers]]).
  - `shell/exec/` pipeline stages re-enter the machine through `machine::evaluate`, handed in as the `StageEval` ([[map/core/exec|exec]]).
  - `NESTED_MACHINE_LIMIT` (24) bounds nested machines on one host stack (`fold-lines` callbacks, host re-entry and `use`). Recursion through [[map/core/prelude|prelude]] list combinators uses the ordinary frame stack, capped by `session.stack_limit`.
  - `Frame` is `To`, `Seq`, `Capture`, `Redirect`, `Try`, `Acquire`, `Guard`, `Cleanup`, `Dir`, `Audit` and `Gather`.
  - `Stack::dispatch_exec` resolves commands and prepares handler entry ([[internals/handler-dispatch|handler-dispatch]]). `use` runs its linked module through `shell::load::run_module`.
- `evaluator/expr.rs` — `eval_prim` interprets every `Prim` on values; `field`, `position` and `lookup` read `Key::{Label, Position, Data}`.
- `evaluator/assemble.rs` — `eval_list` (`ListRef::concat`), `eval_update` (`MapRef::insert_many`), `eval_map` (left to right, a later entry replaces an earlier). `eval_list` and `eval_map` lay down each run of written elements at once.
- `evaluator/pattern.rs` — `destructure` stages every binding of a `Pattern` before `bind` installs any.
- `evaluator/scope.rs` — `WithinScope::parse`, the options that the machine lays on `ψ`.

Evaluated runtime values and the shell the machine mutates are in [[map/core/shell-state|shell-state]]; compiler IR is [[map/core/ir|ir]]; builtin bodies are [[map/core/builtins|builtins]]; the typed input is [[map/core/typecheck|typecheck]]. Errors carry their site as [[design/failure|failure]] says.
