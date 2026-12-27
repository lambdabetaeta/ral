# Only a binding captures

**A command's output becomes a value only at a binding, a `let`, a forced block that stands as a value, or a `guard`'s acquisition, in the mode its right-hand side's inferred head selects; arguments, joins and handler arms unify and never coerce.**

## Why

One coercion site keeps the checked tree equal to what was typed: a producer is a command or a value by unification alone, and the one place bytes become text is visible in the IR as `Capture` then `Decode`. The mode reads only the head the right-hand side has when the binding closes, never a later use of the name ([[design/capture|capture]]).

## Where

- `Generator::bind_rhs` decides the mode and `captured_string` builds the wrapper (`core/src/typecheck/generate.rs`); they are called only from `Generator::let_` and, for an acquisition, `Generator::guard` (`core/src/typecheck/generate/control.rs`).
- Test: `capture_checks_output_and_elaborates_command_bindings_inline` (`core/src/typecheck/generate/control.rs`).

## See also

[[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]], [[decisions/261206_single-pass-graph-hm|single-pass graph HM]], [[decisions/260811_a-coercion-is-syntax|a-coercion-is-syntax]], [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]], [[internals/type-inference|type-inference]].
