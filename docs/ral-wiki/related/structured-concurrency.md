---
verified_at_commit: 224fd18b
verified_at_date: 2026-12-09
against: [design/control-operators, internals/cancellation, design/residency]
---

# Structured concurrency, regions and brackets

N. J. Smith, *Notes on structured concurrency, or: Go statement considered
harmful* (2018), and Trio's nursery; Haskell's `bracket` and `resourcet`'s
`ResourceT`; Tofte and Talpin's regions (POPL 1994) and their successors;
Clinger, *Proper tail recursion and space efficiency* (PLDI 1998).

**These works share one question: which scope ends the work, or frees the
memory, that a computation started.** Brackets and `letregion` answer with
LIFO lifetimes, i.e. a resource is released at the exit of the scope that
acquired it, in reverse order. A sliding window, such as `par`'s set of
running workers, does not have a LIFO lifetime. A nursery and a `ResourceT`
table instead keep one lexical exit and let the set beneath it change, and
`gather` is ral's instance of this
([[design/control-operators|control-operators]],
[[decisions/261020_gather|gather]]).

## Correspondences

- **A nursery is a gather.** Trio's `async with open_nursery()` waits for
  every child at exit, and cancels the others when one raises. A `gather`
  joins its children on return and cancels and drains them on a halt; a
  worker's body is an implicit gather.
- **Cancel scopes are scope nodes.** A Trio task inherits its nursery's
  cancel scopes, and a worker hangs under its gather's entry scope
  (`Cradle`). A shielded cancel scope is a cleanup's shield
  ([[internals/cancellation|cancellation]]).
- **A brood is a `ResourceT` table.** `runResourceT` is one bracket over a
  mutable table of release actions, which `allocate` extends and `release`
  shrinks. A `Brood` is that table specialised to handles: `spawn` enrols a
  child, a child is pruned once it is claimed and has ended, and the exit
  drains the rest.
- **`bracket` is `guard`.** Both mask acquisition, and both run releases in LIFO order.
  [[decisions/261111_a-guard-acquires|a-guard-acquires]] adopts the mask, and
  passes the ending to the release as `generalBracket` does.
- **Regions have the same limitation.** `letregion ρ in e` frees ρ at the
  exit of `e`, so a value whose lifetime is queue-shaped must live in an
  outer region, or the regions must nest; a `guard` per birth is the second
  option. Aiken, Fähndrich and Levien (PLDI 1995) separate allocation and
  freeing from lexical scope. The capability calculus (Walker, Crary and
  Morrisett, TOPLAS 2000) and linear regions (Fluet, Morrisett and Ahmed, ESOP
  2006) make regions first-class, so that their lifetimes need not nest.
- **A frame that acts after its body costs a tail call.** Clinger's account of
  proper tail recursion explains what `dynamic-wind`, an effect handler,
  `letregion` and `guard` have in common: each leaves a frame behind its body,
  so the body is not in tail position. A `gather` is one such frame around the
  whole scheduler, and the scheduler's recursion beneath it remains a tail
  call.

## Divergences

- **There is no nursery value.** Trio passes the nursery as an object, so a
  task may spawn into a scope that does not enclose it. In ral a birth belongs
  to the innermost gather in whose extent it occurs. A handle that leaves its
  gather is claimed at the gather's exit, and a later `await` on it fails as
  already claimed.
- **Unowned work remains.** Smith argues that unscoped spawning should not
  exist. ral keeps two further owners, the session and nobody (`detach`),
  because a shell's background work must be able to outlive the command that
  started it ([[design/residency|residency]]).
- **A gather fails with one error.** Trio raises an exception group holding
  every child's failure. A gather raises the first failure in birth order at
  the join (for `par`, the first in time, found by `poll`), then cancels and
  drains the remaining children without reporting their failures.

## The expressivity question

**In a pure language whose only cleanup construct is a lexical bracket,
guarding a FIFO window appears to need nesting proportional to its length.** A
release is closed over the environment in which it was installed. State
produced afterwards can reach it only through the stack, i.e. by nesting, or
through a cell scoped outside it. The conjecture is that n items need nesting
of depth Ω(n). It follows that a nursery, like local state, would not be
macro-expressible from such brackets in Felleisen's sense (*On the expressive
power of programming languages*, Science of Computer Programming 17, 1991).
The conjecture is unproved, and the wiki knows of no statement of it for
brackets.

With user-defined handlers, a state handler installed outside the guard would
let the release read the window at constant depth. ral's handlers reinterpret
external commands only ([[design/effects-handlers|effects-handlers]]), so the
smallest addition that suffices is a scoped mutable cell. The brood is that
cell, restricted to handles.

## What ral could borrow

- **A region index on handles.** Kiselyov and Shan's lightweight monadic
  regions (Haskell Symposium 2008) prevent a resource from leaving its scope
  with a rank-2 region variable, as `runST` does. If `gather` quantified a
  region index on the `Handle`s born inside it, an escaped handle would be a
  type error rather than a runtime failure. The cost is an extra parameter on
  every `Handle` and a distinguished region for session births.
