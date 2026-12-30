---
status: active
verified_at_commit: 792c40efe
verified_at_date: 2026-12-30
anchors: [Unifier, Generator, Rank, SchemeId, Graph, Scheme, Site, SiteCell, comp_in, generalizing, bind_rhs, snapshot_scheme, import_scheme, typecheck]
---

# Single-pass Algorithm J over a ranked graph unifier

**Type inference is one syntax-directed pass over a ranked first-order union-find graph, with binding modes and call splits chosen eagerly.**

## Context

Inference must choose two things that change the checked program: whether a `let` captures its right-hand side's output, and whether a call must first force a returned thunk. Deciding them lazily needs an inferring IR phase, suspended matches and a readback pass. A single pass decides them when the head is known and accepts a left-to-right discipline in return.

## Decision

- **One graph.** Value types, computation types, rows and grades are ranked slots in one union-find arena. A rank orders `Weak < Region(n) < Generic`: unification keeps the lower rank and lowers everything reachable, and a failed unification rolls back every slot write ([[invariants/a-failed-equation-leaves-the-graph-clean|a failed equation leaves the graph clean]]).
- **Union before recursion.** Compound constructors merge their roots before they unify their children, so the equi-recursive types a program writes terminate without pair tables. The exception is a list, map, record or variant that a scheme holds and no use copies: it is compared and never united, so that no use of the scheme leaves its mark on the next, and the pairs compared are remembered for the one equation. A value-anchored and a computation-anchored stream are one regular tree and unify by root merging. A cycle must pass through data, checked at a bind and at a merge of two non-data constructors; row spines stay finite.
- **A scheme is a graph.** `Scheme` and `Site` share one node-graph representation: free nodes carry `kind`, `deep` and `weak` inline, and cycles are back-edges. `generalize` marks `Generic` every node of a deeper region from which a variable or a grade is reached; `instantiate` copies only the `Generic` subgraph at the current rank and shares the rest; `import_scheme` allocates `weak` nodes at `Weak` and every other node at `Generic`; `snapshot_scheme` closes a scheme through `Graph::new` ([[invariants/schemes-leave-closed|schemes leave closed]]). A free grade stays quantified, weak or not.
- **A call is split where its head returns.** `M v₁ … vₙ` takes its arguments left to right: an arrow takes one, a producer `F^ε B` with arguments left is bound and forced, `M v₁ … vᵢ to h. (force h) vᵢ₊₁ …`, with `B ≐ U C`, and a head of unknown type is equated with an arrow. Among the arguments checked together, literal blocks come last, so siblings guide a block's parameter types.
- **One pass builds checked IR.** `Generator` owns `Unifier` and returns each node with its type; there is no inferring phase and no hole. Checking runs through tail positions (`comp_in`, `Expected`): a `let` or sequence hands its expected type to its rest, and each arm of a join meets the join target as soon as it is checked.
- **The binding mode is chosen eagerly.** `bind_rhs` reads the right-hand side's resolved head when a `let` or a `guard`'s acquisition closes, and nothing later ([[design/capture|capture]]): a function-typed right-hand side has the tail of its written spine suspended as syntax and binds a thunk, `F^w Unit` is wrapped in capture and decode and binds a `String`, `F^p A` runs and binds `A`, a free grade is fixed to `p`, and an undescribed computation is unified with `F^p α` for fresh `α`.
- **A unit seals at its end.** After the pass, `Generator::finish` checks the deferred argv gates and sorts diagnostics by span. For a module, `undecided_exports` refuses any public export that reaches a weak node. Only on success does `typecheck` snapshot each `Define` scheme, fill every boundary call's `SiteCell` with a snapshot, and record the residual uses a later unit readmits.

## Rejected

- **Suspended-match elaboration.** Generation emits `bound` and `apply` matches that wait for a known head, defaults them at region close and decides them in a separate solver and readback over an inferring IR with holes. It buys binding modes and call splits that don't depend on order, at the price of an extra IR phase, hole annotations and a conflicting-defaults error.
- **One-sided obligations.** Pair tables and structural keys over variable-versus-structure obligations, with a global hash-consing table, make a co-inductive guard complete. Union before recursion terminates the same cycles with none of them.

## Consequences

- **A `let` on an unconstrained parameter is left-to-right.** `{ |f| let y = !$f; if true { !$f } else { echo a } }` commits `f` to `Returns α` at `let y` and refuses the join; writing the `if` first captures. The refusal cites the committing `let`.
- **A call on a parameter is left-to-right too.** `{ |f| f 2 3 }` takes `f` for a function of two parameters, and refuses one that returns a block after the first unless something earlier told so; `{ |a b| f $a $b }` wraps such a function.
- **A unification step is linear in the structure it walks:** each bind and merge runs its cycle, depth and kind checks over it; `find` is near-constant by union by size and path compression.

## Where

- `core/src/ty/graph.rs`: `Graph` (`Graph::new`), `Site`, `SiteCell`. `core/src/ty/scheme.rs`: `Scheme`. `core/src/ty/fmt.rs`: `show`, the one type renderer.
- `core/src/typecheck/unify.rs`: `Unifier`, `SchemeId`, `generalize`, `instantiate`, `monomorphic`, `unify_producers`; `unify/store.rs`: `Rank`, the arena and its undo trail; `unify/graph.rs`: `import_scheme`, `snapshot_scheme`, `snapshot_site`.
- `core/src/typecheck/generate.rs` and `generate/{call,control,data,scope}.rs`: `Generator`, `comp_in`, `generalizing`, `bind_rhs`, `finish`, `join_target`.
- `core/src/typecheck.rs`: `typecheck`, `undecided_exports`.

See [[decisions/261224_the-grade-on-f-stays|the grade on `F` stays]], [[internals/type-inference|type inference]], [[internals/compilation-ladder|the compilation ladder]] and `docs/SPEC.md` §§18–20.
