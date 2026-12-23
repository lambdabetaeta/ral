# A weak type beneath a thunk does not cross units

**A stored name whose scheme reaches a weak residual beneath a thunk or handle is unusable in a later unit; weak first-order data is readmitted instead.**

## Why

A value of undecided type has been admitted against nothing yet. Data can be admitted later, before the first phrase of the unit whose use fixes its type ([[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]); a thunk or handle cannot be forced or consumed at import, so its type could never be checked against that use. The walk tracks whether each node is reached delayed, so a shared or recursive node is judged in both contexts. A file a host loads is refused where it publicly defines such a name, since only later units could use it; a script or command line is not, since its later statements may. A module is stricter: any weak node a public definition reaches refuses the module.

## Where

- `Scheme::delays_weak` (`core/src/ty/scheme.rs`); `Generator::note_residual_use` refuses the use as `DelayedResidual` (`core/src/typecheck/generate.rs`); `undecided_exports` (`core/src/typecheck/generate.rs`) refuses the definition as `UndecidedExport`, in a module or a `Unit::{File, Host}`; `readmit` (`core/src/shell/evaluator.rs`) for data.
- Tests: `delays_weak_follows_mu_equations_in_each_context` (`core/src/ty/scheme.rs`); `loaded_files_refuse_each_public_definition_no_later_unit_could_use` (`core/src/typecheck.rs`); `weak_data_beside_a_decided_function_is_legal_and_readmitted_before_use` (`core/tests/integration/api/session.rs`).

## See also

[[invariants/schemes-leave-closed|schemes-leave-closed]], [[decisions/260930_a-let-generalises-what-is-not-weak|a-let-generalises-what-is-not-weak]], [[decisions/260606_cacheless-module-loader|cacheless-module-loader]].
