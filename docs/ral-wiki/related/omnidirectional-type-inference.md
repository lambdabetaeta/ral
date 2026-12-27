---
verified_at_commit: 84fbac632924aa6cad300cc8c918a463920360e5
verified_at_date: 2026-12-24
against: [design/types, design/capture, internals/type-inference, decisions/261206_single-pass-graph-hm]
---

# Omnidirectional inference: why ral stays single-pass

**Omnidirectional inference exists to settle shape-dependent elaboration. ral has none beyond the coercions local to a `let` or a call, so it keeps single-pass Algorithm J over integer ranks and accepts left-to-right sensitivity there.**

The paper is O'Brien, Rémy and Scherer's; ral's side is [[decisions/261206_single-pass-graph-hm|single-pass-graph-hm]] and [[internals/type-inference|type-inference]].

## What the paper solves

In ML with shape-dependent elaboration, such as disambiguating nominal record projections, a naive single-pass checker depends on statement order.

- **Suspended matches (§2.4, §4.1).** A constraint waits for the known outer constructor of a scrutinee type, then emits the selected branch's constraints without letting the branch justify its own scrutinee.
- **Contextual propagation (§5).** `Uni-Type` and `Uni-Var` wake a match when surrounding equations determine a constructor; `Uni-BackProp` propagates known shapes from an instance back into a regional variable in its definition.
- **Partial schemes and region trees (§6).** So that a later call can refine an already-generalised definition, schemes stay partial across sibling regions. That needs a region tree in place of integer levels and incremental instantiation.

## Why ral does not adopt it

Two local coercion sites do not pay for a second elaboration phase and a deferred solver.

- **A call is split eagerly.** Where a head is known to return, the split is the only typing of the call, and a head of unknown type is taken for a function ([[design/types|types]]). Records are structural open rows ([[design/row-types|row-types]]) and the form of a key selects record, list or map indexing syntactically ([[decisions/261102_a-written-key-is-a-name|a-written-key-is-a-name]]). Nothing waits for a constructor.
- **The binding's coercion is decided eagerly.** Only a binding chooses between running, capturing and suspending ([[invariants/only-a-binding-captures|only-a-binding-captures]], [[design/capture|capture]]). Deciding at the binding needs no pending nodes, suspended-match queue or defaulting diagnostics.
- **Integer ranks suffice.** Every `let` closes and generalises at the exit of its region, schemes leave closed ([[invariants/schemes-leave-closed|schemes-leave-closed]]), and each definition has one checked body before it runs ([[internals/type-inference|type-inference]]).
- **Grade entailment is local to unification.** A returner or handle payload that excludes `Unit` entails the value grade at the moment it is unified, with no general constraint solver.

## The accepted boundary

- **Left-to-right sensitivity on an unconstrained parameter.** A binding or a call decides from what precedes it, never from a later use. Checking through tail positions narrows the gap the paper's §5 closes by propagation: each arm of a join meets the target the context and earlier arms shaped, so a `let` in a later arm sees an earlier arm's `Command`. A refusal cites the committing `let`. How many of a sample of functions depend on order, with grades and without, is counted in [[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]].
- **No instance-to-definition back-propagation.** A definition has one closed body and runs eagerly in a session, so partial schemes and incremental instantiation have nothing to refine.

Cite: O'Brien, Rémy and Scherer, *Omnidirectional type inference for ML: principality any way*, 2025, [arXiv:2511.10343](https://arxiv.org/abs/2511.10343).
