---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/grant, design/authority-tables]
---

# Access-control algebra: PBel and XACML

**ral's grant is a fragment of Bruns and Huth's PBel over Belnap's FOUR, using information join `⊕` and truth meet `∧` only and closing to a decision once, at enforcement; its exclusion-wins rule is deny-overrides, the fail-safe choice among XACML's combining algorithms.** The structure and its laws are [[design/authority-tables|authority-tables]]; the decision is [[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]].

## Combining algorithms

- **Both choices are standard.** XACML's rule-combining algorithms include *deny-overrides* and *permit-overrides*; the threat model chooses.
- **A sandbox takes deny-overrides.** Saltzer and Schroeder's *fail-safe defaults* base access on explicit permission; deny-overrides is that principle applied to composition ([[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).
- **One rule keeps composition analysable.** Bruns and Huth aim at analysable composition; Tschantz and Krishnamurthi formalise *safety*, *monotonicity* and *independent composition*. A rule that varied by axis, or a specificity letting an exact file reopen an excluded directory, would let an unrelated line change a verdict elsewhere.
- **No specificity, so no shadowing.** Al-Shaer and Hamed catalogue the anomalies of prefix-ordered firewall rules: *shadowing*, *generalization*, *correlation*, *redundancy*. In ral a broad allowance over a narrow exclusion is Both, which refuses.
- **The operators are an algebra.** Bonatti, De Capitani di Vimercati and Samarati give policy union, intersection and difference; restriction is intersection, extension a union that every exclusion survives.

## The PBel fragment

Evidence is a pair `(p, n)` of positive and negative support: `(0,0)` Neither, `(1,0)` Allow, `(0,1)` Deny, `(1,1)` Both; `≤k` raises both bits and `≤t` raises `p` and lowers `n`. This is the product bilattice over the Booleans (Ginsberg; Fitting). ral uses these terms of Bruns and Huth (§3, §4.1) and no others:

- basic policies `(t if X)` and `(f if X)`, an authored allowance or exclusion of `X`, and the constant `t`;
- `⊕`, `(p, n) ⊕ (q, m) = (p ∨ q, n ∨ m)`, identity `⊥`: extension, the evidence of two fragments together;
- `∧`, `(p, n) ∧ (q, m) = (p ∧ q, n ∨ m)`, identity `t`: restriction;
- `↓`, `p↓ = p[⊤ ↦ f][⊥ ↦ f]` (§6): permit exactly when `p ∧ ¬n`, applied once, where a decision is enforced.

Consequences:

- **Every enforced policy is `↓(E₀ ∧ E₁ ∧ … ∧ Eₙ)`, every `⊕` before every `∧`.** `(B ∧ R) ⊕ E` would permit what `R` withholds, so extension runs once, before the first restriction ([[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]], [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]]).
- **FOUR is kept although `↓` identifies Both with Deny**, because PBel's negation tells them apart and adding it must not change the representation.
- **Neither is not an authored deny** ([[invariants/a-missing-allowance-is-never-an-exclusion|a-missing-allowance-is-never-an-exclusion]]).
- **Outside the fragment:** priority, negation, knowledge meet, provenance of evidence, argument policies, a policy-expression language.

## What the reference gives

From Bruns and Huth:

- §2: FOUR as the simplest non-trivial bilattice, after Ginsberg.
- §3, §4.1: core PBel with basic policies `(b if rp)`, the derived operators, the wrappers `↓` and `↑`.
- §6: the idioms ral uses: conflicts resolved at the top level, absolute prohibitions, and SPL's AND as `(p ⊕ q)[⊤ ↦ f]`, which is deny-overrides.
- §11: three-valued composition is subsumed by PBel.

## What is ral's own

PBel composes policies and says nothing of objects, filesystems or kernels. ral adds, each argued on its own page:

- **Request domains.** Running reads and writing reads; a layer pairs its fs authority with running reads only within its own lexical chain ([[design/authority-tables|authority-tables]]).
- **Polarity-dependent identity.** An allowance holds by position under the name as stored; an exclusion under every spelling and by the object its walk held ([[invariants/grants-judge-objects|grants-judge-objects]], [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]]).
- **Omission indexed by role.** An omitted axis is `t` in a policy and `⊥` in an extension fragment, and the two roles are two types.
- **Verbs, net and GPU.** Verbs are sets of positive evidence; net and GPU are sticky vetoes, decisions rather than evidence.
- **Support.** Carriers and the dynamic linker enter the kernel's tables as `⊕` allowances that every exclusion beats, a contract the in-process guard does not share ([[design/two-enforcers|two-enforcers]], [[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]).
- **Denotational activation.** A layer restricts exactly where some axis does not denote `t`.
- **Restriction is stacking.** The authored form is not closed under intersection, so a stack keeps its chains and meets their answers at the concrete access ([[internals/capability-enforcement|capability-enforcement]]).
- **Exclusions are guardrails.** A copy, a newly written program or a script fed to an interpreter is a different request ([[internals/exec-judgment|exec-judgment]]).

See also [[design/grant|grant]] and [[related/system-c|system-c]], the typed account of the same restriction.

Cite:
- Saltzer and Schroeder, *The protection of information in computer systems*, **Proceedings of the IEEE** 63(9), 1975, [doi:10.1109/PROC.1975.9939](https://doi.org/10.1109/PROC.1975.9939).
- OASIS, *eXtensible Access Control Markup Language (XACML)*, the rule-combining algorithms.
- Bruns and Huth, *Access control via Belnap logic: intuitive, expressive, and analyzable policy composition*, **ACM TISSEC** 14(1), 2011, [doi:10.1145/1952982.1952991](https://doi.org/10.1145/1952982.1952991); Imperial College DTR11-6.
- Bonatti, De Capitani di Vimercati and Samarati, *An algebra for composing access control policies*, **ACM TISSEC** 5(1), 2002, [doi:10.1145/504909.504910](https://doi.org/10.1145/504909.504910).
- Tschantz and Krishnamurthi, *Towards reasonability properties for access-control policy languages*, **SACMAT** 2006, <https://cs.brown.edu/~sk/Publications/Papers/Published/tk-reasonability-ac-pol/>.
- Al-Shaer and Hamed, *Firewall policy advisor for anomaly discovery and rule editing*, **IFIP/IEEE IM** 2003; *Discovery of policy anomalies in distributed firewalls*, **IEEE INFOCOM** 2004.
- Belnap, *A useful four-valued logic*, 1977; Ginsberg, *Multivalued logics*, **Computational Intelligence** 4(3), 1988; Fitting, *Bilattices and the semantics of logic programming*, **Journal of Logic Programming** 11(2), 1991, and *Bilattices are nice things*, 2002.
