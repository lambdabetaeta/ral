# A term walk runs on the compile stack

**Every recursive walk over a term runs on the compile stack, and one that spends a large frame on each level grows it, because the language bounds term depth nowhere.**

## Why

- A sum `$[1+…+1]`, a curried lambda, a `?` or `elsif` chain and a block's statements each add one AST or IR level per element; the parser bounds only delimiter nesting (`NESTING_DEPTH_LIMIT`). A depth bound would reject a long block, which is a `Bind`/`Seq` chain.
- 2 000 levels overflow every walk on a 2 MB thread in a debug build. So `compile_and_typecheck` runs parse, elaboration and typecheck on one thread with a 64 MiB reservation, committed only as touched. That alone would end the whole process, every agent in it included, on a generated sum of some ten thousand terms. So the walks whose frames are large, elaboration's over expressions, the checker's over computations and a term's `Occ`, go through `on_term_stack`, which goes on in a new stretch of stack when little is left.
- Drop glue recurses as well, and a checked `Toplevel` is dropped on the caller's thread, which may have 2 MB. `Ast` and `CompKind` drop the part that makes a flat form high on the same growing stack once little is left; a drop with room to spare does nothing more.
- A type's depth is bounded nowhere either, since a substitution builds types the program never wrote: twenty lines make one a million levels deep. So every walk along a type's height grows its stack on demand (`on_graph_stack`) or keeps a list of what is left, a stored graph is two flat arrays, and nothing that the checker makes along a type's height overflows when it is dropped: `UnifyError::payload` holds the cause of a clash without that cause's own, and `run_returned` nests a call that runs block after block to the right.

## Where

- `on_compile_stack` and `COMPILE_STACK` (`core/src/compile.rs`); `NESTING_DEPTH_LIMIT`, `on_term_stack` and `has_stack` (`core/src/syntax.rs`); the `Drop`s of `Ast` (`core/src/syntax/ast.rs`) and `CompKind` (`core/src/ir.rs`); `on_graph_stack` (`core/src/ty/graph.rs`).
- Tests: `a_term_deeper_than_the_callers_stack_compiles` and `a_type_is_as_deep_as_its_program_makes_it` (`core/tests/integration/api/deep_terms.rs`).

## See also

[[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]], [[internals/compilation-ladder|compilation-ladder]].
