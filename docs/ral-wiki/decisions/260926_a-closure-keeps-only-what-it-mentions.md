---
status: active
amended_by: [decisions/261216_runtime-values-are-evaluated-data]
verified_at_commit: f0f06629
verified_at_date: 2026-12-17
anchors: [Value::thunk, Value::close, Env::restrict, Env::EMPTY, Node::occ, Occ::of]
---

# A closure keeps only what it mentions

**A thunk value is its term paired with the environment restricted to the names the term mentions, restricted at formation; computation closures stay unrestricted.** Written ⟨M, ρ|occ(M)⟩.

## Context

A top-level `let` stays bound for the life of a session. A closure formed afterwards that captured the whole session ρ would keep every earlier binding alive, whether or not its body ever reads it. A name expired by a [[internals/binding-leases|binding lease]] would stay resident in every closure formed while it was bound, and every closure's footprint would be the size of the session.

By the standard lemma ⟦M⟧ρ = ⟦M⟧(ρ|occ(M)), narrowing ρ changes nothing observable. It changes residency only.

## Decision

- **occ, not FV.** `occ(M)` is every name `M` mentions, bound or free: every variable, bare command head and `Rec` group member. The surplus over free variables (a session `x` that `M` rebinds before reading, a binding named like a `^name` head) is kept and never read. It costs bytes, never meaning. Only the session tier is narrowed; natives and prelude stay shared whole.
- **Restriction happens at thunk formation, with no derived-value exception.** Only thunks carry an environment: forming a thunk restricts ρ to the body's occ, while denoting a list, record, map or variant literal evaluates each component directly into an evaluated value carrying no environment. Projecting a field or taking a list suffix therefore drops unreferenced siblings immediately. Names beneath a thunk resolve ρ then Σ when it runs.
- **occ is cached on the node.** A node's occurrence set is computed on first use and shared, so a nested node contributes its stored set rather than being walked again; a node built at run time pays only if something restricts to it.
- **Restriction that drops nothing is the identity.** The allocation is shared, and every empty capture is `Env::EMPTY`, refcount-free. Marshalling identifies environments by allocation, so shared captures stay shared in the marshalled image.
- **Computation closures are transient and unrestricted.** The machine's ⟨M, ρ⟩ holds the whole environment `M` was reached in; it is never stored, sent, or kept alive by a binding. Scrubbing it per step would be Clinger's safe-for-space closure conversion, a cost per step this decision does not pay. A `Rec` group restricts once, at its unfolding.
- **U-β.** `Force(Thunk M)` enters `M` under the current environment: a literal `!{ … }` closes nothing and walks nothing.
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

- `core/src/shell/runtime/value.rs`: `Value::thunk`, `Value::thunk_node`; `core/src/shell/runtime/close.rs`: `Value::close`.
- `core/src/shell/runtime/env.rs`: `Env::restrict`, `Env::EMPTY`; `core/src/ir.rs`: `Node::occ`, `Occ::of`.
- Narrative: [[internals/evaluator-machine|evaluator-machine]]; value representation: [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]].
