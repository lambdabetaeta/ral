---
status: active
amended_by: [decisions/261102_a-written-key-is-a-name, decisions/261102_the-checked-ir-is-the-calculus, decisions/261206_single-pass-graph-hm]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [Rank, mark_weak, WeakSource, generalize]
---

# A `let` generalises what is not weak

**A `let` generalises every variable of its result type that is neither free in the environment nor weak; there is no value restriction, because ral has no reference cells.**

## Context

A checked boundary is only as good as the type recorded at its call. With plain generalisation `let doc = from-json …` would have type `∀α. α`, and no use of `doc` would reach the check that admits the decoded value ([[decisions/260930_a-boundary-is-checked-against-its-type|a boundary is checked against its type]]).

## Decision

- **A weak variable has one type for the whole unit.** The result of a boundary call is weak, and so is a residual an earlier unit stored; a weak variable is neither quantified by any `let` nor copied at a use, so every use of the name fixes the same type.
- **Weakness is a rank, and unification spreads it.** `mark_weak` lowers a boundary result's nodes to `Rank::Weak`; unification keeps the lower rank and lowers whatever meets a weak node, so a variable unified with a weak one is weak. `generalize` quantifies only nodes in a region deeper than the current one, so it never quantifies a weak node.
- **A mismatch that meets a weak variable says so.** The diagnostic notes that the type is shared by every use in its unit and names the boundary that made it weak.
- **There is no value restriction.** ML restricts generalisation because `ref [] : ∀α. α list ref` lets one cell be written at one type and read at another. ral has no first-class cell, and every other way a value of an undecided type enters typed code is a boundary, whose result is weak. The restriction would guard nothing and would cost `let f = map $g` its polymorphism.

## Rejected

- **The value restriction,** for the reason above. If ral gains a reference cell it returns with it.
- **Generalising a boundary's result,** which makes the recorded type unconstrained and the check vacuous.

## Where

- `core/src/typecheck/unify/store.rs`: `Rank` (`Weak`, `Region`, `Generic`) and its `meet`.
- `core/src/typecheck/unify.rs`: `Unifier::mark_weak`, `generalize`, `WeakSource`.
- `core/src/typecheck/generate/call.rs`: `Generator::boundary` marks each boundary call's result weak.

See [[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a weak type beneath a thunk does not cross units]] and [[decisions/261206_single-pass-graph-hm|single-pass graph HM]].
