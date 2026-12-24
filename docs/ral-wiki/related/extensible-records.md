---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/row-types, design/records-and-maps]
---

# Extensible records: principal types against concatenation

**Extensible-record calculi from Wand through Rémy, Gaster and Jones, and Leijen trade principal types against concatenation. ral keeps the update of one base, which has principal types, and refuses concatenation, which does not.** A record literal with a spread replaces fields its base has and adds none ([[design/row-types|row-types]]).

## The calculi

- **Wand (1991)** types concatenation by inferring a *set* of types, one per way the operands might overlap.
- **Harper and Pierce (1991)** make concatenation symmetric and pay in explicit compatibility constraints.
- **Rémy (1992)** gives concatenation for free, once presence and absence flags are in every type; the flags are the precondition, not the discount.
- **Gaster and Jones (1996)** carry `lacks` predicates in qualified types.
- **Leijen (2005)**, *scoped labels*, permits duplicate labels, retained in value and type; selection takes the first. Extension is prepend-and-shadow, `r − l` removes the first occurrence, and update and rename derive from it. There is no concatenation. Rows are equal up to permutation of *distinct* labels, and unification is *(uni-row)* with a termination side condition that TREX lacked. Variants are the dual over the same rows.

## No principal type for concatenation

**The obstruction is the literature's, not an implementation's.** Typing `ρ ++ [l: Int]` against `[l: α | ρ']` has two incomparable solutions: `l` comes from the left operand, or from the right with `ρ` lacking it. A concatenation constraint has no most general unifier, so row unification would stop being unitary.

Each way out is priced:

- **Compatibility constraints** (Harper–Pierce) or **`lacks` predicates** (Gaster–Jones) add a predicate slot to every `Scheme`, which is serialised and so becomes persisted-format surface.
- **Presence flags** (Rémy) put a flag in every type, and over rows that retain duplicates they do not compose: selecting `l` while its flag is unknown is stuck.
- **Duplicate-retaining rows** (Leijen) avoid both but have no concatenation to offer.

PureScript's `Union` constraint is the borrowable form of the predicate route: the compiler discharges `Union l r u` when enough of the three rows are known, with functional dependencies determining the third from two, and defers it otherwise. It charges the same predicate slot.

## What ral keeps

- **Update of one base, with a principal type.** `[...$b, l̄: v̄]` demands of `$b` a slot at each written label and yields a record over the same tail ([[invariants/a-record-spread-adds-no-field|a-record-spread-adds-no-field]]). This is Leijen's update `{l := x | r}`, typed directly.
- **Leijen's row unifier.** `unify_row` pairs the *i*-th occurrence of a label on one side with the *i*-th on the other in one pass over the spines, so it tolerates duplicate labels. It refuses leftovers over one shared tail, Leijen's side condition `tail(r) ∉ dom(θ₁)`.
- **No term builds a duplicate label**, so shadowing is unobservable. A literal writes a label once (E0007) and has one spread, written first; an update's result row is flat over its base's tail. Selection's first-match rule and Leijen's restriction `r − l` therefore have nothing to act on, and on the rows programs can write, unification is plain Rémy unification.
- **Two alphabets.** Leijen runs records and variants over one label namespace. ral separates bare labels from backtick labels, and the two never unify ([[design/records-and-maps|records-and-maps]]).
- **Variants carry absence.** A field that may be absent over a record not known where it is read cannot be typed by a row; it travels as `` `some v `` or `` `none `` ([[invariants/absence-is-a-variant|absence-is-a-variant]]).

## What the refusal buys and costs

- **Buys:** plain Hindley–Milner ([[design/types|types]]), unitary row unification and no predicate slot in a `Scheme`.
- **Costs:** one idiom, a default merged behind a record whose fields are not known where the merge is written.
- **No deletion rescues the idiom.** Reading a label requires naming it in a row, and naming it in the result row forces every caller to supply it, which makes the entries behind an open spread dead under every sound typing. Typing the merge at `[ρ]` and forgetting the trailing fields would let `ρ` instantiate to `Empty`, so a closed record type would describe a value with more fields than it names; closed rows are exact because structural equality compares key–value pairs (`docs/SPEC.md` §4.10). Un-exacting them is width subtyping, a different calculus.
- **The direction is reversible.** Every program ral accepts stays accepted under a richer row calculus, so the restriction can be lifted; a weaker typing could only be withdrawn.

## What ral could borrow

- **Predicates with a modern solver**, in the PureScript form above, if the idiom must exist.
- **Restriction**, typed `[l: α | ρ] → [ρ]`, if update or rename is wanted; it would need duplicate labels to be buildable again. Leijen's motivating idiom, overriding an environment's field and restricting to re-expose the outer one, is served in ral by the dynamic context, whose frames pop at scope exit ([[design/scoping|scoping]]).
- **Leijen's implementation menu.** Labelled vectors with compiler-folded offsets give constant-time selection on open rows, and extension predicates `l|r` are always solvable, so they never surface in types.

Cite:
- Wand, *Type inference for record concatenation and multiple inheritance*, **Information and Computation** 93(1), 1991, [doi:10.1016/0890-5401(91)90050-C](https://doi.org/10.1016/0890-5401(91)90050-C).
- Harper and Pierce, *A record calculus based on symmetric concatenation*, **POPL** 1991, [doi:10.1145/99583.99603](https://doi.org/10.1145/99583.99603).
- Rémy, *Typing record concatenation for free*, **POPL** 1992, [doi:10.1145/143165.143202](https://doi.org/10.1145/143165.143202).
- Gaster and Jones, *A polymorphic type system for extensible records and variants*, Nottingham NOTTCS-TR-96-3, 1996.
- Leijen, *Extensible records with scoped labels*, **TFP** 2005.
