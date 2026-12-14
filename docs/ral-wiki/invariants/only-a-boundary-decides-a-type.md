# Only a boundary decides a type

**A builtin whose scheme quantifies a variable only its result mentions is a registered boundary or diverges.**

## Why

Such a variable lets each call choose its own result type: `∀α. F α` is a cast that gives any program any type, a claim nothing verifies. A boundary makes the claim true by admitting the value at run time against what the program uses; `fail`, `raise`, `exit` and `quit` never return. The builtin tables are not the whole perimeter: a bound head that is not a block is refused as `HeadBoundToValue`.

## Where

- `Scheme::has_result_only_var` (`core/src/ty/scheme.rs`), a test-only predicate reached from other crates through `test_access`.
- Tests: `a_result_only_variable_is_a_boundary_or_divergence` (`core/src/builtin.rs`); `a_result_only_variable_in_the_editor_surface_is_a_boundary` (`ral/src/repl/plugin/ed_builtins.rs`); `a_result_only_variable_in_the_exarch_tables_is_a_boundary` (`exarch/src/shell_eval/builtins/tests.rs`).

## See also

[[invariants/a-boundary-returns-data|a-boundary-returns-data]], [[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]].
