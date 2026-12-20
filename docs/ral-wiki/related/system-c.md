---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/grant, design/effects-handlers, design/cbpv, design/exec, design/scoping, design/authority-tables, design/builtins]
---

# System C: effects and capabilities reconciled

**System C is the typed account of what `grant` does dynamically: boxing is thunking, self-masking is capability-set subtraction, and ral keeps only the restriction half of the judgment.** A capability is permission over the effect set, and *mentioning* that authority is itself an effect; in call-by-push-value terms, *boxing is thunking and unboxing is forcing the effect of mentioning a capability* (§6.8). ral resolves authority on the dynamic context and checks it at run time ([[design/grant|grant]]); System C lifts the same structure into types, term by term.

## The shared thesis

- **Mentioning authority is an effect; the thunk delays it.** In ral `$`-deref is inert and a thunk delays everything it holds; the effect happens when a command is forced, an external ([[design/exec|exec]]) or a builtin that reaches the world or the shell's state ([[design/builtins|builtins]], [[design/cbpv|cbpv]]). In System C a *block*, a second-class function, may close over capabilities, and doing so is the effect, suspended by `box` and discharged by `unbox`. ral already has the thunk; System C shows a thunk can carry a capability set.

## Correspondences

- **Scope-based authority is ral's choice.** System C's base, System Ξ, is scope-based: authority is whatever is in scope, with no effect types. That is ral's dynamic ambient authority, under which a caller cannot know lexically what a callee performs ([[design/scoping|scoping]]). `box` and `unbox` cross selectively into types; ral never crosses.
- **Self-masking is capability-set subtraction.** In System C's `try` rule, `𝒞 = (𝒞₁ \ {f}) ∪ 𝒞₂`, the `\ {f}` accounts for `f` being bound in the handled computation, not in the clause; `σ at {f}` is ill-formed outside the delimiter (Theorem 3, Corollary 9). The corresponding scope in ral is the handler prefix outside the selected frame, extended by frames the arm installs ([[design/effects-handlers|effects-handlers]]). This analogy concerns handler visibility, not the ambient grants the arm runs under ([[design/scoping|scoping]]).
- **grant is the restriction half; ral has no requirement half.** System C's `𝒞` reads two ways: as input, a restriction on what is available, which is grant's meet-narrowed authority; as output, a requirement of what the body uses. Nothing in ral computes which operations a body performs.
- **ral keeps the layers of its order.** System C orders capability sets by inclusion, so the ordered term is one static set. grant's authored form is not closed under intersection, so a stack holds each layer and folds their answers at the access ([[design/authority-tables|authority-tables]]).
- **Regions are `within`.** System C's scoped state (§5.2) needs no type while a handle is used second-class, and enters the type only when boxed to escape. `within [dir: …]` is such a region.

## Divergences

- **Open external names versus bound capabilities.** ral's operations are external names resolved through `PATH` ([[design/name-resolution|name-resolution]]), so a bare command name is ambient authority. System C's capabilities are term variables bound by handlers, a strict object-capability discipline: the principled fix, at the cost of ergonomics ral keeps.
- **Full CBPV versus fine-grain call-by-value (§6.8).** System C cannot abstract over computations, so a block must be boxed to be returned. ral's thunks return computations directly; `box` is System C's workaround for what ral has natively.
- **No first-class `resume`.** System C's handlers reify multi-shot continuations, which forces a cyclic capability-set constraint on the continuation binder and fixed-point inference, the authors' hardest open problem (§5.3, §5.6), which they say "only arises since we offer support for first-class continuations". ral's tail-resumptive handlers avoid it.

## What ral could borrow

- **Selective boxing where a static bound is wanted.** The case is a boundary that wants a static bound on the effect set rather than only the run-time check of grant, such as the [[design/exarch-architecture|exarch]] sandbox. Adopting it broadly would contradict ral's dynamic authority ([[design/exec|exec]]). Not adopted.

Cite: Brachthäuser, Schuster, Lee and Boruch-Gruszecki, *Effects, capabilities, and boxes: from scope-based reasoning to type-based reasoning and back*, **PACMPL** 6 (OOPSLA 2022), [doi:10.1145/3527320](https://doi.org/10.1145/3527320).
