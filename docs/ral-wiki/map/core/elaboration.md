---
generated_at_commit: 73c8b90993007e2da4e5fc77d1153fc3bcf7ed58
generated_at_date: 2026-12-20
covers_paths: [core/src/elaborator.rs, core/src/elaborator/]
---

# Map: core / elaboration

**The elaborator lowers the flat surface AST to CBPV [[map/core/ir|IR]] and is the only phase that knows surface sugar.** What it lowers and why is told in [[internals/compilation-ladder|compilation-ladder]]; the per-form rules are in `docs/SPEC.md`.

Entry: `elaborate<E>(ast, bindings, script, loader: Loader<'_, E>) -> Result<Unchecked, Refusal<E>>` in `elaborator.rs`, parametric in module-loading refusal (`Refusal::{Parse, Spread, DuplicateFields, Use}`) so `elaborator` depends on neither `typecheck` nor `compile` (`compile.rs` lowers `Refusal<UseRefusal>` into `CompileError`). A `let` becomes `Phrase::Define`, the members of one recursive group share a `Rec` group, everything else is a `Run`. `Loader` links each written `use` path at check time and returns the checked `Module` ([[design/modules|modules]]).

- `elaborator.rs` — `Elaborator` (scope, name resolution, the binds accumulator), `to_val` and `wrap_binds` (an effectful operand is bound to a fresh name so primitives see only values), `refer` (a lexical reference, which also draws stretch edges), `word_val` (a literal word's value, read from `WordLiteral::classify`), `refuse` (the first refusal stands, read once at the end).
- `elaborator/group.rs` — `parts` partitions a statement list into statements and stretches of block definitions (SPEC §5.7); `sccs` splits a stretch's dependency graph into recursive groups.
- `elaborator/statements.rs` — `toplevel_phrase`, nested statements, and `elab_stretch`, which takes a stretch of block definitions from `group::parts` and splits it into recursive groups with `group::sccs`.
- `elaborator/calls.rs` — head dispatch: a bound bare head becomes an application of its value, an unbound one `Exec`; `^name`, path and tilde heads select external dispatch directly ([[design/name-resolution|name-resolution]]); redirects.
- `elaborator/branches.rs` — `if`, `elsif` and `case` arms (`elab_if`, `elab_case_arm`, `elab_arm`, `elab_arm_unit`) and short-circuit joins emit `Arc<Comp>` arms directly (unwrapping literal blocks and wrapping held values in `Force`); a context that may not run gets a fresh binds accumulator, so an untaken arm's effects cannot escape.
- `elaborator/expr.rs` — `elab_expr`, the exhaustive traversal of `Ast`, and literal lowering.
- `$SCRIPT` is baked as a string from the compiling file's path; a virtual source has none and refuses the reference.
- Synthetic names start with `%` (`ir::synthetic`, `ir::is_synthetic`), outside the identifier alphabet, so no source text names one; pinned by the test `synthetic_names_are_outside_the_identifier_alphabet` in `core/src/ir/tests.rs`.

The checked output is produced by [[map/core/typecheck|typecheck]]; the IR invariant is [[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]].
