---
status: active
amended_by: [decisions/261112_runtime-values-are-value-closures]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [ValClos::thunk, ValClos::close, Env::restrict, Env::EMPTY, Node::occ, Occ::of, ListRef::suffix]
---

# A closure keeps only what it mentions

**A thunk value is its term paired with the environment restricted to the names the term mentions, restricted at formation; computation closures stay unrestricted.** Written ⟨M, ρ|occ(M)⟩.

## Context

A top-level `let` stays bound for the life of a session. A closure formed afterwards that captured the whole session ρ would keep every earlier binding alive, whether or not its body ever reads it. A name expired by a [[internals/binding-leases|binding lease]] would stay resident in every closure formed while it was bound, and every closure's footprint would be the size of the session.

By the standard lemma ⟦M⟧ρ = ⟦M⟧(ρ|occ(M)), narrowing ρ changes nothing observable. It changes residency only.

## Decision

- **occ, not FV.** `occ(M)` is every name `M` mentions, bound or free: every variable, bare command head and `Rec` group member. The surplus over free variables (a session `x` that `M` rebinds before reading, a binding named like a `^name` head) is kept and never read. It costs bytes, never meaning. Only the session tier is narrowed; natives and prelude stay shared whole.
- **Restriction happens at formation.** `ValClos::thunk` restricts to the body's occ; `ValClos::close` restricts the capture of a list, record or map literal likewise and pulls each missing direct name's value from Σ into the capture. Names beneath a thunk resolve ρ then Σ when it runs.
- **occ is cached on the node.** A node's occurrence set is computed on first use and shared, so a nested node contributes its stored set rather than being walked again; a node built at run time pays only if something restricts to it.
- **Restriction that drops nothing is the identity.** The allocation is shared, and every empty capture is `Env::EMPTY`, refcount-free. Marshalling identifies environments by allocation, so shared captures stay shared on the wire.
- **Computation closures are transient and unrestricted.** The machine's ⟨M, ρ⟩ holds the whole environment `M` was reached in; it is never stored, sent, or kept alive by a binding. Scrubbing it per step would be Clinger's safe-for-space closure conversion, a cost per step this decision does not pay. A `Rec` group restricts once, at its unfolding.
- **A derived value shares its parent's environment.** A list tail, `snoc` and `concat` results, and a component read off a list, record or map keep the parent's ρ, so `rest` in `[x, ...rest]` holds the bindings of the elements it dropped until it dies. Restricting at every step would make a loop over a list quadratic.
- **U-β.** `Force(Thunk M)` puts `M` in focus under the current environment: a literal `!{ … }` closes nothing and walks nothing.
- **A worker starts from its creator's session.** `spawn` and a pipeline stage seed the child's `shell.env` from the spawning shell, and the body's capture rides in its closure, so session reads inside a worker (`use`, `explain`) agree with the creator's.

The law is stated as an invariant in [[invariants/a-closure-keeps-only-what-it-mentions|a closure keeps only what it mentions]].

## Rejected

- Caching free variables on the `thunk` and `rec` nodes instead of occ: a memo of the same walk, at the price of two annotated IR structs.
- Scrubbing at `close` alone: a law that holds by audit, not by construction.
- A worker whose session is its capture: session reads would see only what the body mentions.

## Consequences

- A closure's footprint is its mentions, so `big` can expire while `f`, which captured it, keeps working ([[internals/binding-leases|binding leases]]).
- Formation walks nothing the node has already cached.

## Where

- `core/src/ir/value.rs`: `ValClos::thunk`; `core/src/shell/runtime/close.rs`: `ValClos::close`; `core/src/ir/value/list.rs`: `ListRef::suffix`.
- `core/src/ir/env.rs`: `Env::restrict`, `Env::EMPTY`; `core/src/ir.rs`: `Node::occ`, `Occ::of`.
- Narrative: [[internals/evaluator-machine|evaluator-machine]]; value representation: [[decisions/261112_runtime-values-are-value-closures|runtime values are value closures]].
