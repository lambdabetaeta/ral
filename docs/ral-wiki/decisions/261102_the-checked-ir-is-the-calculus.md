---
status: active
amended_by: [decisions/261216_runtime-values-are-evaluated-data]
verified_at_commit: 4acbde62
verified_at_date: 2026-12-19
anchors: [CompKind, Prim, Val, Value, eval_prim, Generator::bind_rhs, suspended]
---

# The checked IR is the calculus

**The checked IR has the CBPV partition: control is syntax, value operations are primitives, and shell interpretation is a separate layer.**

## Context

The checked tree is what the evaluator runs and what the checker types. If operations on values were computations that could run other computations or consult shell state, the evaluator would need sub-evaluation inside an operation, and the checker's typing of an operation would not be the calculus's typing of it.

## Decision

- **Control** is the CBPV core: return and force, abstraction and application, bind and sequence, recursion, conditional and case (both carrying computation arms directly), `try`, `guard` and `capture`. Failure is the machine's `Err(Break)` state, not a computation. Application pushes one argument frame per argument and runs the head. `M to x. N` takes only a producer: `M : F A`, as typed and as run.
- **Primitives** operate on values: every operand is a `Val`, and a primitive looks up no command and runs no computation. It may fail.
- **Shell** forms interpret commands and scopes: execution, pipelines, redirects, `within`, `grant`, `spawn`, `gather`, `audit`, `~`, and `use`. A `use` holds a checked module linked at check time and run under the prelude alone.
- **Every new IR form is classified into exactly one of the three.** The constructors are listed in [[map/core/ir|the IR map]]; the rule on primitives is [[invariants/a-primitive-takes-only-values|a primitive takes only values]].
- **Pure compiler syntax.** The IR carries no runtime-only constructors (no bytes, builtins, handles or runtime builtin form). A builtin is a bare evaluated runtime value ([[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]). A boundary builtin stays expanded over `Exec`, keeping its per-use checked site ([[decisions/260930_a-boundary-is-checked-against-its-type|a boundary is checked against its type]]).

## Rejected

- **A runtime rule that forces a returned block, converts a value producer to a command, or boxes a function meeting `to`,** which makes the checked tree differ from what the checker typed.

## Consequences

- **Primitives take only values,** so the checker's typing of a primitive is the calculus's: a value judgement with no effect, and the evaluator never needs a nested evaluation to compute one.
- **The elaborator and the checker write what would otherwise be evaluator mechanism.** Computations an operation depends on are hoisted into binds in written order, so a repeated computed map key fails only after every operand has run; interpolation is render binds followed by one concatenation.
- **The checker writes three coercions.** A binding that captures a command's output is `Capture(M) to d. Decode(d)` in the tree. A function-typed right-hand side runs its written prefix and has its function tail `T` suspended as `return {T}`. A call `M V` whose `M` returns a block is `M to h. (force h) V` ([[internals/type-inference|type-inference]]). So no runtime rule forces implicitly, converts a producer to a command, or boxes a function ([[decisions/260811_a-coercion-is-syntax|a coercion is syntax]], [[decisions/261206_single-pass-graph-hm|single-pass graph HM]]).

## Where

- `core/src/ir.rs`: `CompKind`, `Prim`, `Val`; `core/src/shell/runtime/value.rs`: `Value`.
- `core/src/shell/evaluator/expr.rs`: `eval_prim`, the exhaustive match over `Prim`; `core/src/shell/evaluator/machine.rs`: the step over `CompKind`.
- `core/src/typecheck/generate.rs`: `Generator::bind_rhs`, `suspended`.

See [[internals/evaluator-machine|the evaluator machine]] and [[internals/compilation-ladder|the compilation ladder]].
