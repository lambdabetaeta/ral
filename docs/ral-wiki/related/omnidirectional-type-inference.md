---
verified_at_commit: 6ba9cadd
verified_at_date: 2026-12-07
against: [design/types, design/capture, internals/type-inference, decisions/261206_single-pass-graph-hm]
---

# Omnidirectional inference: why ral stays single-pass

**ral declines omnidirectional inference and suspended matches, choosing
single-pass Algorithm J over a ranked graph unifier instead.** Alistair
O'Brien, Didier Rémy and Gabriel Scherer, *Omnidirectional type inference for
ML: principality any way*,
[arXiv:2511.10343](https://arxiv.org/abs/2511.10343). This comparison reads the
[paper's HTML](https://arxiv.org/html/2511.10343), especially §§2.4–2.5, 4.1, 5
and 6, against ral's
[[decisions/261206_single-pass-graph-hm|single-pass graph HM]] decision and
[[internals/type-inference|inference algorithm]].

## What the paper solves

In ML with shape-dependent elaboration (such as disambiguating nominal record
projections), a naive single-pass checker depends on statement order.

- **Suspended matches (§2.4, §4.1).** A constraint waits for the known outer
  constructor of a scrutinee type, then emits the selected branch's constraints
  without letting the branch justify its own scrutinee.
- **Contextual propagation (§5).** `Uni-Type` and `Uni-Var` wake a match when
  surrounding equations determine a constructor; `Uni-BackProp` propagates
  known shapes from an instance back into a regional variable in its definition.
- **Partial schemes and region trees (§6).** To let a later call refine an
  already-generalised definition (like `getx`), schemes stay partial across
  sibling regions, requiring a region tree rather than integer levels and
  incremental instantiation that revisits existing instances.

## Why ral does not adopt it

**Plain CBPV removes the main pressure for omnidirectional solving, and the one
remaining coercion does not pay for a second IR phase and deferred solver.**

- **Application has no shape dispatch.** Application is plain CBPV `C-App`
  (`A → C`), never splitting returned thunks implicitly. Records use structural
  open rows ([[design/row-types|row types]]), and key form selects record, list,
  or map indexing syntactically
  ([[decisions/261102_a-written-key-is-a-name|a written key is a name]]). None
  of these requires waiting for a constructor.
- **One local coercion (`bind_rhs`).** Only `let` (and `guard`'s acquisition)
  inspects a computation head to decide between running and capturing output
  ([[design/capture|capture]]). Deciding `bind_rhs` eagerly in one pass avoids
  a pending IR phase, holes, a suspended-match queue, and defaulting conflict
  diagnostics.
- **Integer ranks suffice.** Every `let` closes and generalises cleanly at exit
  of its region (`rank > current_rank` marked `Rank::Generic`). Regions form a stack,
  schemes leave closed as checked type graphs
  ([[invariants/schemes-leave-closed|schemes leave closed]]), and each
  definition has one elaborated body before execution.
- **Producer grade entailment stays local to unification.** `grade_watchers`
  inside `Unifier` immediately entail `Value` whenever a returner or handle
  payload's head or kind excludes `Unit`, without a general constraint solver
  or suspended match queue.

## The accepted boundary

- **Left-to-right sensitivity at `let` on an unconstrained parameter.** A
  binding decides from what precedes it, never from a later use
  ([[design/capture|grades and capture]]). Checking through tail positions
  narrows the gap the paper's §5 closes by propagation: each arm of a join
  meets the target the context and earlier arms shaped, so a `let` in a later
  arm sees an earlier arm's `Command`. A refusal cites the committing `let`.
- **No instance-to-definition back-propagation.** Even with suspended matches,
  ral's execution model (one closed body per definition, run eagerly in a
  session) excludes partial schemes and incremental instantiation. Accepting
  eager `bind_rhs` aligns the checker's simplicity with that execution boundary.
