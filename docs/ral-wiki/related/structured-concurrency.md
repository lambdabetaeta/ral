---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/control-operators, internals/cancellation, design/residency, decisions/261020_gather, decisions/261111_a-guard-acquires]
---

# Structured concurrency, regions and brackets

**Brackets and `letregion` release in LIFO order, which a sliding window does not follow; a nursery or a `ResourceT` table keeps one lexical exit over a set that changes beneath it, and `gather` is ral's instance** ([[design/control-operators|control-operators]], [[decisions/261020_gather|gather]]).

The works compared share one question: which scope ends the work, or frees the memory, that a computation started. They are Smith's *Notes on structured concurrency* and Trio's nursery; Haskell's `bracket` and `resourcet`'s `ResourceT`; Tofte and Talpin's regions and their successors; Clinger's account of proper tail recursion. A sliding window, such as `par`'s set of running workers, has no LIFO lifetime.

## Correspondences

- **A nursery is a gather.** Trio's `async with open_nursery()` waits for every child at exit and cancels the rest when one raises. A `gather` joins its children on return and cancels and drains them on a halt; a worker's body is an implicit gather.
- **Cancel scopes are scope nodes.** A Trio task inherits its nursery's cancel scopes; a worker's scope hangs under its gather's entry scope ([[internals/workers|workers]]). A shielded cancel scope is a cleanup's shield ([[internals/cancellation|cancellation]]).
- **A gather's child table is a `ResourceT` table.** `runResourceT` is one bracket over a mutable table of release actions, which `allocate` extends and `release` shrinks. A gather's table holds handles: `spawn` enrols a child, a child leaves once claimed and ended, and the exit drains the rest.
- **`bracket` is `guard`.** Both shield acquisition and release, both release in LIFO order, and a `guard`'s release receives the ending, as `generalBracket`'s does ([[decisions/261111_a-guard-acquires|a-guard-acquires]]).
- **Regions share the limitation.** `letregion ρ in e` frees ρ at the exit of `e`, so a value with a queue-shaped lifetime must live in an outer region. Aiken, Fähndrich and Levien separate allocation and freeing from lexical scope; the capability calculus of Walker, Crary and Morrisett and the linear regions of Fluet, Morrisett and Ahmed make regions first-class, so their lifetimes need not nest.
- **A frame that acts after its body costs a tail call.** `dynamic-wind`, an effect handler, `letregion` and `guard` each leave a frame behind their body, so the body is not in tail position (Clinger). A `gather` is one such frame around all of `par`'s scheduler, whose recursion beneath it is a tail call.

## Divergences

- **There is no nursery value.** Trio passes the nursery as an object, so a task may spawn into a scope that does not enclose it. In ral a birth belongs to the innermost gather in whose extent it occurs. A handle that leaves its gather is claimed at the gather's exit, and a later `await` on it fails as already claimed.
- **Not all work is scoped.** Smith argues that unscoped spawning should not exist. ral has two owners besides a gather, the session and nobody (`detach`), because a shell's background work must outlive the command that started it ([[design/residency|residency]]).
- **A gather fails with one error.** Trio raises an exception group of every child's failure. A gather raises the first failure in birth order at the join (`par`, the first in time, found by `poll`), then cancels and drains the other children without reporting theirs.

## Open question

Two conjectures, neither proved; no statement of either for brackets is known.

- **Ω(n) nesting.** In a pure language whose only cleanup construct is a lexical bracket, guarding a FIFO window of n items needs nesting of depth Ω(n). A release is closed over the environment in which it was installed; state produced afterwards reaches it only through the stack, by nesting, or through a cell scoped outside it.
- **Macro-inexpressibility.** If so, a nursery, like local state, is not macro-expressible from such brackets in Felleisen's sense.

With user-defined handlers, a state handler installed outside the guard would let the release read the window at constant depth. ral's handlers reinterpret external commands only ([[design/effects-handlers|effects-handlers]]), so the smallest sufficient addition is a scoped mutable cell; a gather's child table is that cell, restricted to handles.

## What ral could borrow

- **A region index on handles.** Kiselyov and Shan's lightweight monadic regions keep a resource inside its scope with a rank-2 region variable, as `runST` does. If `gather` quantified a region index on the `Handle`s born inside it, an escaped handle would be a type error rather than a runtime failure. The cost is a parameter on every `Handle` and a distinguished region for session births.

Cite:
- Smith, *Notes on structured concurrency, or: Go statement considered harmful*, 2018.
- Tofte and Talpin, *Implementation of the typed call-by-value λ-calculus using a stack of regions*, **POPL** 1994.
- Aiken, Fähndrich and Levien, *Better static memory management*, **PLDI** 1995.
- Walker, Crary and Morrisett, *Typed memory management via static capabilities*, **TOPLAS** 22(4), 2000.
- Fluet, Morrisett and Ahmed, *Linear regions are all you need*, **ESOP** 2006.
- Clinger, *Proper tail recursion and space efficiency*, **PLDI** 1998.
- Felleisen, *On the expressive power of programming languages*, **Science of Computer Programming** 17, 1991.
- Kiselyov and Shan, *Lightweight monadic regions*, **Haskell Symposium** 2008.
