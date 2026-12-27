# Output grade pairs only with Unit

**Inference never produces an output-graded returner or handle of a non-unit type: written output pairs only with `Unit`, and a non-unit payload entails the value grade.**

## Why

`F^w A` writes output and returns `A`; only `Unit` can stand for a command, so a command never passes as a non-unit value ([[design/capture|capture]]). A free grade is bound to the value grade once its payload excludes `Unit` by head or kind; over a free payload that admits `Unit` it watches the payload and fires when it is narrowed. A quantified grade may sit over such a payload, and each instantiation registers its own pair.

## Where

- `register_producer`, `fire_grade_watches` and `producers_clash` (`core/src/typecheck/unify.rs`), the watch table `push_watch` / `take_watches` (`core/src/typecheck/unify/store.rs`); `unify_producers` applies the clash check at every merge of two returners or handles.
- Tests: `every_scheme_pairs_a_grade_with_one_value_type` (`core/src/shell/builtins/tests.rs`); `number_kind_joins_keep_the_value_grade_in_both_orders`, `numeric_spawn_handle_lists_keep_grade_type_pairing_in_both_orders` (`core/tests/integration/api/typecheck/binding_modes.rs`).

## See also

[[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]] (why the grade is there, though it matters at `Unit` alone), [[design/types|types]], [[invariants/only-a-binding-captures|only-a-binding-captures]], [[related/call-by-push-value|call-by-push-value]].
