# A failed equation leaves the graph clean

**A unification that fails rolls back every slot write, so the type graph is exactly as before the equation.**

## Why

The checker reports an error and keeps going, and some callers try an equation only to learn whether it holds. A half-applied equation would leave bindings, ranks and grade watches that no source construct caused, and the next verdict would depend on what failed before it.

## Where

- `Unifier::transactional` (`core/src/typecheck/unify/store.rs`) records every slot write, grade-watch edit and arena growth on an undo trail and unwinds the trail on `Err`. `unify_ty`, `unify_comp` and `unify_row` (`core/src/typecheck/unify.rs`) each run in it, and `probe` always rolls back.
- Pinned by `failed_unification_rolls_back_arena_atomically` (`core/src/typecheck/unify.rs`).

## See also

[[internals/type-inference|type-inference]].
