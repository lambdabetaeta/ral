---
status: active
amended_by: [decisions/261021_one-path]
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [Evidence, Extension, Table::meet, Grant::extend, ExecRules::join_top, GrantStack::admit, Withheld, region]
---

# Authority is Belnap evidence

**Fs and exec authority is a PBel policy: Belnap evidence composed pointwise and
closed only at enforcement; an exclusion beats every allowance; a ceiling is
extended once, then only restricted.**

## Context

A grant answers one question on two axes: which rules speak to this request,
and which of the speakers decides. A policy that stores a final verdict per
rule cannot answer it compositionally, because a verdict forgets whether it
was refused or merely unmentioned. The guard and both kernels must also read
one meaning, and Landlock has no rule order at all. The semantics is
Bruns and Huth's PBel over Belnap's FOUR
([[related/access-control-algebra|access-control-algebra]]).

## Decision

- **Evidence is a pair of Booleans, `positive` and `negative`.** Neither is not
  a deny. Both is not malformed: allowing a directory and excluding a subtree
  produces it inside the subtree.
- **Operators.** `∧` ands positive support and ors negative, and composes
  restricting layers; `⊕` ors both, and composes supplied fragments; `↓`
  (`positive && !negative`) is applied once, where a request is enforced.
  Nothing below that boundary stores a verdict.
- **One table serves both axes.** A `Table` is two sets, allowances and
  exclusions. Evidence at a subject is computed from them, never stored, so a
  key cannot hold Both. The meet keeps every exclusion and keeps an allowance
  where both tables support its own subject, so
  `⟦a ∧ b⟧ = ⟦a⟧ ∧ ⟦b⟧` at every subject; one set of property tests states it
  for fs and for exec.
- **No precedence.** The refusal cites some exclusion that applies, the one
  matching in the least way, in stable key order, never the deepest.
- **Roles are types.** A `Grant<Resolved>` omits an axis to mean unrestricted
  (`t`); an `Extension` omits an axis to state nothing (`⊥`). `Grant<Resolved>::extend`
  is the only consumer of an `Extension` and returns a layer, so a ceiling is a
  base extended once, before it is pushed; a stack has no extension. Where the
  base omits exec, extending by a fragment that says anything yields every
  program less its exclusions (`ExecRules::join_top`); no grant value spells
  that table.
- **Running reads, at the stack.** A layer's read region joins the run places
  of the exec meet over that layer and the layers beneath it, so an
  fs-only restriction hides a program the enclosing grants run only by
  excluding it. A layer never makes readable, by naming it in exec, what a
  layer beneath it withholds.
- **Writing reads, at the layer.** A write allowance is a read allowance.
- **Carriers and the dynamic linker are support**, joined as allowances that
  yield to every exclusion on either axis
  ([[decisions/261004_exec-carriers|exec-carriers]]).
- **Activation is denotational.** A layer restricts exactly where some axis
  does not denote `t`; an exec table of every program with no exclusion
  restricts nothing.
- **Guard and kernel read one table.** The projection is folded from the same
  stack that admitted the launch, so it never permits what the guard refuses
  ([[invariants/the-kernel-admits-no-program-the-guard-refuses|the-kernel-admits-no-program-the-guard-refuses]]);
  the two folds stay two because one is a query at a subject and the other a
  materialisation a kernel tests later
  ([[design/two-enforcers|two-enforcers]]).
- **ral's binary is an ordinary host file**, judged by the same tables
  ([[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]]);
  exarch pushes one exec exclusion of its own binary wherever exec restricts
  ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).

The laws that follow, each pinned on its own page:

- An exclusion beats every allowance:
  [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]].
- A request nothing allows is refused for the missing permission, never as an
  exclusion:
  [[invariants/a-missing-allowance-is-never-an-exclusion|a-missing-allowance-is-never-an-exclusion]].
- A pushed layer permits nothing the stack did not:
  [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]].
- An extension never removes authority; only an exclusion does:
  [[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]].
- What a layer lets write it lets read:
  [[invariants/what-a-layer-lets-write-it-lets-read|what-a-layer-lets-write-it-lets-read]].
- Support yields to every exclusion:
  [[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]].
- Allowances are positions and exclusions are objects:
  [[invariants/grants-judge-objects|grants-judge-objects]]; an exclusion holds
  under every spelling:
  [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]].
- A program launches only from a judgment:
  [[invariants/nothing-launches-unjudged|nothing-launches-unjudged]].

## Rejected

- **Rank, specificity or last-match precedence.** An exact file or a deeper
  directory then reopens an excluded directory, and so does a carrier; ranked
  exec beside exclusion-wins fs gives one grant two meanings. A ranked table also needs a witness chosen by depth, and a rendering
  whose order equals the guard's: Seatbelt is last-match-wins, Landlock is an
  unordered allow list, so the kernels could only approximate it.
- **Closing verdicts early.** A table that stores the final answer per key
  cannot tell a gap from a deny. The meet then either writes a default as a
  deny, which holds every other spelling of that name, or needs a case proof
  that it did not.
- **A three-state key** (allowed, authored deny, unset). Unset is a key that
  must never speak and never render, which is what absence already is.
- **One fs table with op-tagged scopes.** A deny binds both operations, so it
  would be written twice, and read and write are never asked together; two
  per-operation tables share one set of exclusions.
- **A namespace tag on paths** (host or guest). It names the machine relative
  to whoever minted the path yet compares as if absolute, so every nested grant
  inside synod's guest meets synod's base to nothing. A guest path is
  spelled by the guest
  ([[invariants/a-guest-path-is-spelled-by-the-guest|a-guest-path-is-spelled-by-the-guest]]).
- **Pairing run places per layer, or at the whole stack.** Per layer, an
  fs-only restriction hides every program the enclosing grant runs outside its
  reads. At the whole stack, a nested grant makes readable, and so runnable,
  what its ceiling withholds, merely by naming it in exec. Looking down the
  stack keeps restriction attenuating.
- **A read grant the kernel alone carries.** The enforcers would disagree; a
  layer that writes a folder without listing it for reading would let a child
  read it and ral not.
- **ral's binary as support, or exempt from exclusions.** A nested ral boots
  with no stack and runs every bundled tool whatever an exec allow list omits;
  support would leak the toolset under every restricted exec.
- **A write freeze**: an exec allowance making the kernel alone withdraw
  write authority from run-admitted directories a broad write covers. It turns
  positive evidence on one axis into negative evidence on another, which the
  extension law and guard/kernel agreement forbid. A write-only exclusion would
  fit these semantics, but fs exclusions refuse every operation. What the
  freeze protected is a declared limit
  ([[design/sandbox-limits|sandbox-limits]], "Writing meets running").

## Where

- `core/src/authority/policy/lattice.rs`: `Evidence`, `Meet`, `Join`,
  `Extension`, `Grant<Resolved>::extend`, `GrantStack`.
- `core/src/authority/policy/table.rs`: `Table`, `Table::meet`, `Withheld`.
- `core/src/authority/policy/exec.rs`: `ExecRules::join_top`,
  `GrantStack::admit`.
- `core/src/authority/policy/fs.rs`: `region` (running reads at the stack,
  writing reads).
- `core/src/authority/sandbox/projection.rs`: the projection folded from the
  same stack.
- `exarch/src/policy.rs`: the ceiling is extended, then every layer is pushed.
