---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [refuse_data_free_cycle, refuse_data_free_merge, bind_ty, bind_comp, CycleVia, CyclicType]
---

# Recursion is guarded by data

**A recursive type must pass through a list, map, record or variant: binding a variable `α` to a structure `τ` is refused, as `CyclicType` (T0073), exactly when `α` is reachable from `τ` along `U`, `→`, `F` and `Handle` alone.**

## Context

- Real programs need recursive data: a nested map (`μβ. Map β`), a stream (a variant with a thunk tail), a tree of records over lists.
- A cycle through arrows alone is untyped λ-calculus: `w $w`, a function returning itself, or `$g $g` from a forgotten argument. Without an occurs check the checker accepted these silently.

## Decision

- **No occurs check through data; an occurs check through everything else.** The unifier stays equi-recursive for data cycles, and a cyclic scheme prints with a μ binder at the node equal to its binding (`μβ. Map β`), not as `∀α. [α]`.
- **The search runs at three sites:** the bind sites `bind_ty` and `bind_comp`, and the merge of two non-data constructors (`Thunk`, `Fun`, `Return`, `Handle`). A merge can close a data-free cycle without any variable bind, and under union-before-recurse whether it did would depend on which root survived, so `refuse_data_free_merge` searches in both directions. A variable–variable union cannot close a cycle: both sides are resolved first, so a structure on either side makes the step a bind.
- **The search never crosses a data edge**, so the non-data subgraph stays acyclic and the search is finite. It carries two bits, whether it crossed a function argument and whether it crossed a wrapper (`F`, `Handle`), and its visited set is keyed by root and both bits.
- **The message names the edge** by which the search met the variable: the function *is applied to itself*, *takes itself as an argument*, or *returns itself* (`CycleVia`).
- **Rows are inductive in their spines, not their field types.** A cycle through a record or variant field is productive and admitted; a cycle of row tails denotes no finite row ([[design/row-types|row-types]]).

## Rejected

- **A full occurs check:** refuses streams and nested maps.
- **Unrestricted recursion:** types every self-application.
- **OCaml's default**, admitting cycles only through polymorphic variants and objects: ral's useful cycles run through maps, records and lists, so the guard widens to all data.

## Where

- `bind_ty`, `bind_comp`, `refuse_data_free_merge` and `refuse_data_free_cycle`: `core/src/typecheck/unify.rs`; `CyclicType` (T0073) and `CycleVia`: `core/src/typecheck/error.rs`.
- Pinned by `data_free_cycles_are_refused_with_exact_via` and `data_free_cycles_closed_by_merges_are_refused_in_either_order` (`core/src/typecheck/unify.rs`).
- See also [[decisions/261206_single-pass-graph-hm|single-pass-graph-hm]], [[internals/type-inference|type-inference]].
