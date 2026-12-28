# A term walk runs on the compile stack

**Every recursive walk over a term runs on the compile stack, and one that spends a large frame on each level grows it, because the language bounds term depth nowhere.**

## Why

- A sum `$[1+…+1]`, a curried lambda, a `?` or `elsif` chain and a block's statements each add one AST or IR level per element; the parser bounds only delimiter nesting (`NESTING_DEPTH_LIMIT`). A depth bound would reject a long block, which is a `Bind`/`Seq` chain.
- 2 000 levels overflow every walk on a 2 MB thread in a debug build. So `compile_and_typecheck` runs parse, elaboration and typecheck on one thread with a 64 MiB reservation, committed only as touched. That alone would end the whole process, every agent in it included, on a generated sum of some ten thousand terms. So the walks whose frames are large, elaboration's over expressions, the checker's over computations and a term's `Occ`, go through `on_term_stack`, which goes on in a new stretch of stack when little is left.
- Drop glue recurses as well, and a checked `Toplevel` is dropped on the caller's thread, which may have 2 MB. `Ast` and `CompKind` drop the part that makes a flat form high on the same growing stack once little is left; a drop with room to spare does nothing more.
- Two walks are over types, not terms: unification alone has a depth budget (`MAX_UNIFY_DEPTH`), since a substitution builds types the program never wrote, and walks along a type graph's height grow their stack on demand (`on_graph_stack`).

## Where

- `on_compile_stack` and `COMPILE_STACK` (`core/src/compile.rs`); `NESTING_DEPTH_LIMIT`, `on_term_stack` and `has_stack` (`core/src/syntax.rs`); the `Drop`s of `Ast` (`core/src/syntax/ast.rs`) and `CompKind` (`core/src/ir.rs`); `MAX_UNIFY_DEPTH` and `on_graph_stack` (`core/src/ty/graph.rs`).
- Test: `a_term_deeper_than_the_callers_stack_compiles` (`core/tests/integration/api/deep_terms.rs`).

## See also

[[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]], [[internals/compilation-ladder|compilation-ladder]].
