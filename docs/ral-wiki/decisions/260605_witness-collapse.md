---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [GrantStack, check_exec, check_exec_name, check_flag, SandboxProjection, Admitted]
---

# No witness guards an authority decision

**No witness type guards an authority decision: a type that seals an identity adds no guarantee, so the check functions fold the whole grant stack themselves.** Authority is data, and the in-process guard and the OS projection are its two readers.

## Context

The property to protect is that a verdict is weighed against the whole folded stack, never one un-intersected layer. A *reduced-authority witness*, a value yielded by a reduce step, constructible nowhere else and required by every decision, would make the chokepoint a visibility fact. But the reduce step is the identity on data: the witness wraps exactly what it is made from, and the property lives in the check bodies, each of which iterates every layer and meets across them. A type that adds a construction step and no guarantee does not earn its place.

## Decision

- **The checks are free functions over a `GrantStack`.** The in-process guard is `authority::guard`: `check_exec`, `check_exec_name` and `check_flag` fold every layer of the stack passed in, and the filesystem judgments are `GrantStack::judge` and `GrantStack::locate`. None takes a single layer.
- **The chokepoint is a module boundary, not a type.** The model and its folds are `authority::policy`, and the guard words their verdicts; no other module decides authority. The boundary is held by review, not by the compiler.
- **The model is data with two readers.** `authority::policy` reads no session and renders nothing. The guard judges each request against the live stack; `SandboxProjection::of` folds the same tables once at spawn, so the two cannot disagree about what a stack permits, only about when the fold ran ([[design/two-enforcers|two-enforcers]]).
- **One mint for a judged launch.** Only `GrantStack::admit` makes an `Admitted`, the proof an exec was judged ([[invariants/nothing-launches-unjudged|nothing-launches-unjudged]]).

## Rejected

- *A reduced-authority witness.* An identity wrapper: a construction step with no guarantee.
- *A typestate for "the stack was folded".* Every check function folds, so there is no unfolded state for a type to exclude.
- *Leaving the model, the guard and the projection in one module.* The projection would name the OS vocabulary and the model would stop being data the backends read.

## Where

- `core/src/authority/guard/enforce.rs`: `check_exec`, `check_exec_name`, `check_flag`.
- `core/src/authority/policy/{lattice,exec,fs}.rs`: `GrantStack`, `GrantStack::admit`, `GrantStack::judge`, `Admitted`.
- `core/src/authority/sandbox/projection.rs`: `SandboxProjection::of`.
