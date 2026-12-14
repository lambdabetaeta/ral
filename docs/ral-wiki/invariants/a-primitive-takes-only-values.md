# A primitive takes only values

**Every checked-IR form is control, a primitive or shell, and a primitive takes only values: it looks up no command and runs no computation.**

## Why

The checker types a primitive as a value judgement with no effect, which is the calculus's typing. A primitive that could dispatch, spawn or evaluate a computation would need sub-evaluation inside an operation, and the checker's types would not describe the run. Computations an operation depends on are hoisted into binds before it ([[decisions/261102_the-checked-ir-is-the-calculus|the-checked-ir-is-the-calculus]]).

## Where

- `Prim` (`core/src/ir.rs`) is a type apart from `CompKind`: every operand of every variant is a `Val`, bare or inside a key, list element, map entry or update field, never a `Comp`.
- `eval_prim` (`core/src/shell/evaluator/expr.rs`) matches `Prim` exhaustively, with no wildcard arm; `Generator::prim` (`core/src/typecheck/generate/data.rs`) types each variant.

## See also

[[map/core/ir|ir]], [[internals/compilation-ladder|compilation-ladder]], [[internals/evaluator-machine|evaluator-machine]].
