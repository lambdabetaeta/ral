---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [RefusedArg, RefusedArg::of_head, ArgvBoundary, Generator::gate, check_gates_and_errors, inspect_ty_head, check_argv, ExecArgNotText]
---

# The exec boundary is gated before the run, where the type says the shape

**The checker refuses a non-word argv argument whose type is resolved when the unit closes, from the same declaration the spawn reads; a type variable or a spread is left to the run.**

## Context

- The refused shapes are stated in [[invariants/exec-argv-is-words|exec-argv-is-words]]; this decision fixes how far the static half reaches.
- The checker holds each argument's type at the exec boundary to type the call at all, yet the only refusal was a match on a run-time value at the spawn, while `docs/SPEC.md` §5.2 promises that known argument-type errors are caught before execution.

## Decision

- **Resolved types only.** Each single argument queues a gate; when the unit closes, a gate whose type has a refused head is diagnosed (T0057), and one still a type variable says nothing. **No program that ran before stops running**; the spawn-time refusal remains the backstop for what a variable hides.

  ```ral
  let r = [a: 1]; cat $r              # T0057, before the run
  let show = { |v| cat $v }; show $r  # the parameter's shape is the run's business
  ```

- **One declaration, two readings.** `RefusedArg::of_head` is the one total, wildcard-free map from a head to a refusal: the checker applies it to the argument's type head, the spawn to the value's head. A new head cannot compile without a verdict for both, and each shape has one remedy, so the static and the pre-spawn error read alike.
- **The gate knows its boundary.** An argv builtin with `ArgvAdmits::Printable`, handled or not (`ArgvBoundary::InShell`), gates only `()`, because rendering there is total and `echo [a: 1]` must run. An external or a builtin with `ArgvAdmits::Words`, handled or not (`ArgvBoundary::Exec`), gates every refused shape.
- **A spread is not gated.** It contributes as many words as its list holds and an empty one contributes none, so a static refusal would reject a call that spawns cleanly:

  ```ral
  let xss = filter $p $lists            # List (List String), possibly empty
  /bin/echo ...$xss                     # no diagnostic; the spawn decides
  ```

## Rejected

- **First-orderness as the predicate:** `List String` is first-order and still refused, so the gate would be incomplete.
- **An obligation on a type variable, discharged when it grounds:** leaves open what a variable that never grounds means (`{ |x| /bin/echo $x }`).
- **Refusing a variable at generalisation:** complete, but it rejects programs that run.
- **Gating a spread's element type:** falsely refuses an empty spread.
- **A separate match on `Ty` in the checker:** two statements of one boundary kept in step by review; a user would meet one refusal and not the other.
- **The spawn's wording for every shape:** the list remedy (spread with `...`) is wrong for a map or a block.

## Where

- `RefusedArg`, `RefusedArg::of_head`, `RefusedArg::remedy`: `core/src/ty/exec_arg.rs`.
- Checker: `Generator::argv` (`core/src/typecheck/generate/call.rs`) queues a gate per single argument and none for a spread; `Generator::gate`, `ArgvBoundary` and `check_gates_and_errors` (`core/src/typecheck/generate.rs`) read each gate through `inspect_ty_head` at unit close; the error is `ExecArgNotText`, T0057 (`core/src/typecheck/error.rs`).
- Spawn: `check_argv` (`core/src/shell/exec/command.rs`).
- See also [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]], [[internals/type-inference|type-inference]], `docs/SPEC.md` §5.2, §6.4.
