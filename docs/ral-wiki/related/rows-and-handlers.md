---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/effects-handlers, design/row-types, design/types, design/scoping]
---

# Rows and handlers: the effect typing ral declined

**Links types effects with the same row machinery ral reserves for data. ral keeps rows off arrows and inverts Links' wild split by making the world effects the handleable ones.**

Hillerström and Lindley, *Liberating Effects with Rows and Handlers*, TyDe 2016: "the abstraction required to implement extensible effects and their handlers is exactly row polymorphism". In Links one Rémy-style row system types polymorphic variants, records and every function arrow's effect signature. ral has both halves, the row unifier ([[design/row-types|row-types]]) and the handler stack ([[design/effects-handlers|effects-handlers]]), and keeps them apart: rows type records and variants, never computations.

## Correspondences

- **The runtime is nearly the same machine.** Their interpreter keeps a first-in-last-out handler stack; an operation unwinds to the innermost handler whose clauses mention it and is forwarded through the rest; handlers are deep. That is ral's [[internals/handler-dispatch|handler-dispatch]]. The machines part at the reify point (their generalised CEK captures the unwound frames as a first-class `k`; ral resumes in place and never reifies) and at the clause interface (a Links handler binds each operation's arguments positionally at the types its effect row assigns; a ral arm's type is fixed by its position, [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]).
- **Equations are dropped on both sides**, in ral because its external-command theory is free ([[related/handlers-of-algebraic-effects|handlers-of-algebraic-effects]]).
- **Both substrates are Levy-lineage.** λρ_eff is fine-grain call-by-value over an A-normal IR, ral is full CBPV, and both type systems are plain Hindley–Milner plus rows, so row polymorphism integrates with inference as `unify_row` shows for data.

## Divergences

- **Effects in types versus effects in scope.** Links puts a static row on every arrow, `{Move:(Player,Int) {}-> Int|e}->`, with presence types making handler pipelines typecheck by row unification. ral tracks no effect in any type: the operation namespace is the open external-command surface and authority is dynamic ([[design/scoping|scoping]], [[design/grant|grant]]), so a function type never says what it performs. This is the *requirement half* ral lacks by choice ([[related/system-c|system-c]]).
- **The wild inversion.** In Links the intrinsic effects (I/O, randomness, divergence) are the *wild* row entry `~>`, unhandleable and interpreted only by the interpreter, while user-declared abstract operations have no meaning until handled. ral inverts both halves: its handleable operations are the world effects, each with a default interpretation (the OS performing the syscall), and there are no meaningless abstract names. In Links a handler *confers* meaning; in ral it *shadows* one ([[design/exec|exec]]).
- **The row flavour.** Links rows are Rémy's, distinct labels with presence information; their §6 puts Koka and Frank on the other side, allowing multiple occurrences of one label in a row. ral's unifier is on that other side, a scoped-label unifier, but no ral term builds a duplicate label, so the rows it meets have distinct labels, as Rémy's do ([[related/extensible-records|extensible-records]]). In a scoped-label effect row a duplicate label is a shadowed outer handler, which is ral's handler-stack discipline.
- **Multi-shot, parameterised and return clauses** are cut as against Plotkin and Pretnar ([[design/effects-handlers|effects-handlers]]). The paper's survey places Multicore OCaml, which drops effect types and makes continuations one-shot, on the same axis; ral sits at its end, where no continuation is materialised.

## What ral could borrow

- **The existence proof for the requirement half.** Should ral want static effect tracking, one row unifier already serves records, variants and effects inside HM inference. The cost is signatures, not implementation, and the natural flavour is scoped-label effect rows as in Koka, mirroring the handler stack, not Links' presence types. Not adopted.

Cite: Hillerström and Lindley, *Liberating effects with rows and handlers*, **TyDe** 2016, [doi:10.1145/2976022.2976033](https://doi.org/10.1145/2976022.2976033).
