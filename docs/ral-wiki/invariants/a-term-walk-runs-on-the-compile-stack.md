# A term walk runs on the compile stack

**Every recursive walk over a term runs on the compile stack, because the language bounds term depth nowhere.**

## Why

- A sum `$[1+…+1]`, a curried lambda, a `?` or `elsif` chain and a block's statements each add one AST or IR level per element; the parser bounds only delimiter nesting (`NESTING_DEPTH_LIMIT`). A depth bound would reject a long block, which is a `Bind`/`Seq` chain.
- 2 000 levels overflow every walk on a 2 MB thread in a debug build. So `compile_and_typecheck` runs parse, elaboration and typecheck on one thread with a 64 MiB reservation, committed only as touched, and no pass needs a guard of its own. The checked `Toplevel` is dropped on the caller's thread.
- Two walks are over types, not terms: unification alone has a depth budget (`MAX_UNIFY_DEPTH`), since a substitution builds types the program never wrote, and walks along a type graph's height grow their stack on demand (`on_graph_stack`).

## Where

- `on_compile_stack` and `COMPILE_STACK` (`core/src/compile.rs`); `NESTING_DEPTH_LIMIT` (`core/src/syntax.rs`); `MAX_UNIFY_DEPTH` and `on_graph_stack` (`core/src/ty/site.rs`).
- Tests: `deep_sum`, `deep_lambda`, `deep_failure_chain`, `deep_elsif_chain`, `deep_block`, `deep_block_reports_an_arithmetic_type_error` (`core/tests/integration/api/deep_terms.rs`).

## See also

[[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]], [[internals/compilation-ladder|compilation-ladder]].
