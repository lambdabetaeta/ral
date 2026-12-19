# A spread fills only an argv

**`...$xs` may appear only where an argv exists — a command, an external, an argv builtin, a handled name — and a spread into value application is refused before the run.**

## Why

A spread splices a list into an argv. A value takes its arguments by application at a declared arity, so it has no argv and `...` has nothing to spread into. A list literal's spread (`[1, ...$xs, 2]`) and a rest pattern (`[first, ...rest]`) build and take apart a list, not an argument sequence, and are not covered.

## Where

- When the head is written as a value or names a lexically bound one, the elaborator refuses the spread as P0001 (`apply_head`, `core/src/elaborator/calls.rs`); pinned by `tests/reject/spread-into-a-bound-lambda.ral` and `spread-into-a-value-parameter.ral`.
- When a bare head resolves at check time to a builtin or a session binding, the checker refuses it as T0056, `TypeErrorKind::SpreadIntoApplication` (`refuse_spread` in `core/src/typecheck/generate/call.rs`); pinned by `tests/reject/spread-into-a-fixed-arity-builtin.ral` and `a_spread_into_detach_goes_inside_its_argv_list` (`core/tests/integration/api/typecheck.rs`).

## See also

[[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]], [[design/builtins|builtins]].
