---
generated_at_commit: f67949e32
generated_at_date: 2026-12-28
covers_paths: [core/src/elaborator.rs, core/src/elaborator/]
---

# Map: core / elaboration

**The elaborator lowers the flat surface AST to CBPV [[map/core/ir|IR]] and is the only phase that knows surface sugar.** What it lowers and why is told in [[internals/compilation-ladder|compilation-ladder]]; the per-form rules are in `docs/SPEC.md`.

- `elaborator.rs` — `elaborate` takes source-borrowing `&[Stmt<'_>]` and returns owned `Unchecked` IR or `Refusal<E>`. `Loader` links each written `use` path ([[design/modules|modules]]). `Elaborator` tracks lexical scopes and the binds accumulator (`to_val`, `wrap_binds`). The names in scope are exactly those the caller passes and those the source binds, so the prelude reaches a source through the session's bindings ([[map/core/prelude|prelude]]). `refer` records stretch edges, `word_val` lowers literal words, and `refuse` records an error and lets elaboration go on, so `Refusal::Static` holds every error of the source.
- `elaborator/error.rs` — `ElaborateError`, a spanned `ElaborateErrorKind`, with its `E` code, message, label, hint and `report`.
- `elaborator/group.rs` — `parts` partitions a statement list into statements and stretches of block definitions with pairwise distinct names (SPEC §5.6); `sccs` splits a stretch's dependency graph into recursive groups.
- `elaborator/statements.rs` — `toplevel_phrase`, nested statements, and `elab_stretch`, which takes a stretch of block definitions from `group::parts` and splits it into recursive groups with `group::sccs`.
- `elaborator/calls.rs` — head dispatch: a bound bare head becomes an application of its value, an unbound one `Exec`; a `Head::Program` (`^` or a path word) is `Exec` of a `CommandWord::Program`, outright ([[design/name-resolution|name-resolution]]); `elab_call` hoists arguments and redirect operands in one pass, as written. `elab_stage` asks `Comp::forces_nothing` which head binds leave their stage.
- `elaborator/branches.rs` — `if`, `elsif` and `case` arms, the `_:` arm included (`elab_if`, `elab_case_arm`, `elab_arm`, `elab_arm_unit`) and short-circuit joins emit `Arc<Comp>` arms directly (unwrapping literal blocks and wrapping held values in `Force`); a context that may not run gets a fresh binds accumulator, so an untaken arm's effects cannot escape.
- `elaborator/expr.rs` — `elab_expr`, the exhaustive traversal of `Ast`, and literal lowering.
- `$SCRIPT` is baked as a string from the compiling file's path; a virtual source has none and refuses the reference.
- Synthetic names start with `!` (`ir::synthetic`, `ir::is_synthetic`), outside the identifier alphabet, so no source text names one; pinned by the test `synthetic_names_are_outside_the_identifier_alphabet` in `core/src/ir/tests.rs`.

The checked output is produced by [[map/core/typecheck|typecheck]]; the IR invariant is [[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]].
