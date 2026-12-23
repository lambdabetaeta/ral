# No use takes decoded data as unit

**The result of a boundary has the kind `nonunit`: a program that needs it to be `()` is refused before it runs, wherever that need comes from.**

## Why

Only a `null` is `()`. Without the kind, a pipe after `env`, or a `try` whose handler returns nothing, would fix the result at `()`, and then every other value read would be refused at run time; in the `try`, a sound document would take the handler. A kind says this wherever two types meet, in either order and in later units, since a stored scheme keeps its kinds.

The kind says two things. Of a type: it is not `()`. Of a value whose type no use has decided: only what `data` claims, so a `null` that is merely passed on is read. No builtin may therefore take a `nonunit` argument: an undecided `()` would reach it unjudged.

## Where

- `Kind::Nonunit` (`core/src/ty/kind.rs`), whose clash with `()` is `TypeErrorKind::ReadAsUnit` (T0074), given to the results in `core/src/typecheck/builtins.rs` and `exarch/src/shell_eval/builtins/harness.rs`; `Walk::free` (`core/src/shell/runtime/admit.rs`) admits an undecided value at `data`; `Scheme::has_nonunit_argument` (`core/src/ty/scheme.rs`), a test-only predicate run over every host's tables.
- Tests: `no_use_reads_a_boundary_at_unit` (`core/src/typecheck/generate/control.rs`); `a_later_unit_cannot_use_decoded_data_as_unit`, `an_undecided_null_is_read_until_a_use_judges_it` (`core/tests/integration/api/session.rs`).

## See also

[[invariants/a-boundary-returns-data|a-boundary-returns-data]], [[design/pipelines|pipelines]], [[decisions/260930_operators-are-kinded|operators-are-kinded]].
