# A boundary returns data

**Every boundary builtin declares a result that is first-order data at every depth and weak, so decoded data has one type per unit and is never a function or handle.**

## Why

A decoded value is admitted against the type its unit solved, and admission can state only data shapes ([[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]). Every type variable in a boundary's result has the kind `nonunit` (`data` where an argument mentions it too) and every row variable is deep, so no field or payload it acquires is a block or handle; using one as a function is a kind error (T0074) at the use, before the run. The result is weak, so no `let` quantifies it ([[decisions/260930_a-let-generalises-what-is-not-weak|a-let-generalises-what-is-not-weak]]).

## Where

- `Scheme::boundary_result_is_data` (`core/src/ty/scheme.rs`), a test-only predicate run over every host's tables; `Generator::boundary` (`core/src/typecheck/generate/call.rs`) marks the result weak.
- Tests: `every_boundary_in_the_core_manifest_returns_data`, `decoded_data_cannot_be_a_function_or_handle_in_its_unit`, `a_boundary_result_is_a_residual_and_never_quantified` (`core/tests/integration/api/typecheck/perimeter.rs`); `every_boundary_in_repl_and_batch_returns_data` (`ral/src/engine.rs`); `every_boundary_in_the_exarch_manifest_returns_data` (`exarch/src/shell_eval/builtins/tests.rs`).

## See also

[[invariants/no-use-takes-decoded-data-as-unit|no-use-takes-decoded-data-as-unit]], [[invariants/only-a-boundary-decides-a-type|only-a-boundary-decides-a-type]], [[design/codecs|codecs]], [[decisions/260930_operators-are-kinded|operators-are-kinded]].
