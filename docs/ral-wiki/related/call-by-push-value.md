---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/cbpv, design/capture, design/pipelines]
---

# Call-by-push-value, and its graded variant

**Levy's call-by-push-value is ral's surface design, not only its IR: values and computations are separate sorts the user writes with different syntax. ral's returner carries a producer grade rather than CBPVE's effect grade, the pipe sits outside the calculus, and computation products are dropped.** The ral side is [[design/cbpv|cbpv]] and [[design/types|types]].

## What ral takes whole

- **The two sorts are two sigils.** `$name` dereferences a value and never forces; a bare head forces. The thunk `{M}` is `U`, a command returning `A` is an `F`, and a block is `U(A → B)`.
- **Sequencing is `to`.** `let` over a command is `M to x. N`. Because the computation runs before its result is bound, what a `let` generalises is a value, and no value restriction is needed ([[design/types|types]]).
- **The subsumption is live.** Eager application is the call-by-value image; passing a thunk `{M}` is a call-by-name call site. Neither discipline is baked in.
- **Evaluation is the stack-machine reading of the calculus**, with an explicit lexical environment in each CEK configuration ([[internals/evaluator-machine|evaluator-machine]]).

## Divergences

- **`F` carries a producer grade.** `F^p A` produces a value; `F^w Unit` is a command and produces output. Grades unify like type variables and the adjunction is unchanged; why a plain `F Unit` would not do for commands is [[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]]. Its coercion, `cap : F^w Unit ⇝ F^p String`, is inserted only where a binding receives a command ([[design/capture|capture]]); a function-typed right-hand side instead suspends its function tail at the binding, so `to` takes only producers ([[internals/type-inference|type-inference]]).
- **The pipe is outside the calculus.** CBPV composes computations by sequencing and application only. `|` is an added combinator whose static rule says only that a stage feeds the next by writing; its content, connecting stdout to stdin, is operational ([[design/pipelines|pipelines]]). It is where ral is a shell rather than a λ-calculus.
- **No computation products.** Computation types are `F A` and `A → C`; Levy's `Πᵢ Bᵢ` is absent, and a record of thunks, a value product of `U`s, serves in its place.
- **The effect interface is fixed.** Levy's calculus is effect-agnostic; ral pins one operation signature, external-command execution ([[design/exec|exec]]), the Plotkin–Power layer over CBPV ([[related/handlers-of-algebraic-effects|handlers-of-algebraic-effects]]).

## CBPVE: ral's grade is not an effect grade

McDermott's CBPVE annotates the returner `F_e A` with a grade `e` from an **ordered monoid** `(E, ≤, 1, ·)`: `1` is no effect, `d·e` is running `d` then `e`, and `d ≤ e` means `e` is more permissive. ral's grade has none of the three:

- **No `1`.** The grade says whether a computation's result is its output, not whether it writes: `echo pre; return $[5]` has type `F^ν Int` for a fresh ν. What a computation may do to the world is the grant's business, never its type.
- **No `·`.** A sequence takes its tail's type. A union grade would need a least upper bound at every `;` and would reopen "value or output?" for `F^w Int`.
- **No `≤`.** A grade variable binds only `p` or `w`, and arms meet by unification. A free unit producer unifies as a command; a `let`-fixed `p` producer does not.
- **The bind applies no grade action.** CBPVE's `Γ ⊢ M to x.N : ⟨⟨d⟩⟩C` acts on the continuation's type so that the operand's behaviour survives a function-shaped tail. ral's bind returns `N`'s type untouched: a `p` operand's value is bound, a `w` operand's output captured.

**An effect grade buys nothing in a shell.** A may-write grade is CBPVE's first example (`E` a powerset of operations, `·` union, `≤` inclusion). But a shell's effects are those of opaque children: whether an external reads its stdin, reads part of it or ignores it is unknowable, so the grade of most computations is a free variable that no rule reads. CBPVE's examples are languages whose operation set the type system owns; a shell's is not.

**Coherence.** For a graded monadic semantics, coherence of implicitly graded terms fails in general: two grade derivations of one ungraded term need not denote the same thing. The paper's sufficient condition:

> **Definition 11.** An ordered monoid `E` has *left-cancellative upper bounds* if, whenever `d·e₁ ≤ d′ ≥ d·e₂`, there exists `e′` with `e₁ ≤ e′ ≥ e₂` and `d·e′ ≤ d′`.
>
> **Theorem 12.** If `E` has left-cancellative upper bounds, coherence holds in every graded model.

A monoid whose multiplication is its join satisfies it with `e′ = e₁ ⊔ e₂`, so a may-use analysis is coherent for free; one that counts writes or tracks order multiplies differently and must be rechecked. ral's grades form no monoid, so the theorem does not apply; it is the check a ral effect system would owe.

**Where ral would narrow CBPVE** if it graded by effect:

- **No subtyping.** CBPVE relates value types (`U C <: U D`, componentwise at products and sums) and makes the arrow contravariant in its domain. ral has no subtyping, so a thunk with slack cannot be re-typed and every arrow is invariant.
- **Coercions at a binding, not a subtyping derivation.** CBPVE has `coerce_D M` over all of `<:`; ral has `cap` and suspension, written by the checker only at a binding.

## What ral could borrow

- **Levy's stack machine and the adjunction models with stacks**, in which the frame stack becomes a statement about stacks and the machine's correctness a simulation result.
- **CBPV's βη-theory** for the pure fragment, which [[design/cbpv|cbpv]] can cite instead of re-deriving.
- **CBPVE's graded-monad semantics** (`F_e A` as `e∗ F T⟦A⟧`) and its `⊤⊤`-lifting logical relation, should the shell want an effect discipline over its syscall signature.

Cite:
- Levy, *Call-by-Push-Value: A Subsuming Paradigm*, **TLCA** 1999, [doi:10.1007/3-540-48959-2_17](https://doi.org/10.1007/3-540-48959-2_17); *Call-by-Push-Value: A Functional/Imperative Synthesis*, Springer 2003, [doi:10.1007/978-94-007-0954-6](https://doi.org/10.1007/978-94-007-0954-6).
- Levy, *Adjunction Models for Call-By-Push-Value with Stacks*, **Theory and Applications of Categories** 14, 2005.
- McDermott, *Grading Call-By-Push-Value, Explicitly and Implicitly*, **FSCD** 2025 (LIPIcs 337), [doi:10.4230/LIPIcs.FSCD.2025.28](https://doi.org/10.4230/LIPIcs.FSCD.2025.28).
