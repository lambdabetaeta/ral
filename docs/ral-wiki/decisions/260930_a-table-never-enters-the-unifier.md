---
status: accepted
generated_at_commit: 30a5ec5f
generated_at_date: 2026-12-09
---

> **Amended 2026-12-09 — A total table is a type.** A table is *total*,
> every key present, or *partial*, every key optional and its absence
> meaningful to its form. A row slot is a label and a type, and a total table
> needs nothing more, so it is a closed record type (`Table::ty`). The rc's
> tail, and its nested `limits:` and `theme:`, may be any expression of their
> type: the tail is checked by `comp_in` against the rc's type, and a record
> literal there is checked key by key, which changes blame and not
> acceptance. A clash is worded by the key that clashed (`table_clash`);
> `Reason::Declared` words only a clash of the label set. The plugin manifest
> is total, used only as the element type of the rc's `plugins:`
> (`Holds::Each`), and its events are a list of the hook-event vocabulary,
> not a table. One instance types every element of a list, so each event
> fixes its handler's result and the manifest's type is ground up to grades.
> Partial tables (`within`, `grant`, `exec:`, `fs:`, a capability profile)
> keep this decision's rule: written, checked key by key, never unified as a
> record type. For total tables this supersedes "the table itself still never
> becomes a unified record type" below, the manifest factory,
> `Holds::Decoded` and the `hooks:` table.

> **Amended 2026-12-09 — every key has a type.** A key's type is a
> `TypeRule`, `fn(&mut Binders) -> Ty`, closed and instantiated at each
> occurrence as a builtin's scheme is, and a vocabulary's row is drawn under
> the same binders, so a declared type may be polymorphic. `env:` is
> `Map String` in the rc and `within`; rc `prompt:` and `startup:` are
> `Setting(Block)`; the manifest's `hooks:` is a table of its events, each
> handler a function of its event's payload, and `keybindings:` a list of one
> closed record whose guard is stated. Only rc `plugins:` is `Holds::Decoded`.
> A key whose keys are data is a map; a closed vocabulary is a table. The
> table itself still never becomes a unified record type.

> **Amended 2026-12-07 — single pass.** Under
> [[decisions/261206_single-pass-graph-hm|single-pass graph HM]] there are
> no binding or application matches, no readback and no per-arm regions. Host
> option fields are ordinary uses during the single pass and reach decoder
> admission sites before end-of-unit sealing; a written `handlers:` map is
> checked arm by arm, each arm by the same rule as any stand-in. The table
> still never becomes a unified record type.

> **Amended 2026-11-12 — Typed session bindings.** The rc writes twelve
> required keys. This supersedes the thirteen-key count in the 2026-11-11
> written-host-options amendment below: `bindings:` is not an rc key. Lexical
> values and functions are top-level `let`s above the options `return`,
> installed with their checked, generalised schemes. `env:` sets environment
> entries only.
> The written-tail and key-by-key checking rules are unchanged.

> **Amended 2026-11-11 — Written host options.** Host files follow SPEC
> §15.3: their options and nested tables are written records, checked key by
> key during generation, as at `within` and `grant`. This supersedes the
> return-ascription bullet below and the “Live return contracts” amendment:
> no inferred-row walk, return-ascription factory equations,
> queued nested checks, scratch table judgement or solver `Settled` phase.
> Fields are ordinary uses that may constrain binding and application
> matches and reach decoder admission sites before readback.
>
> A manifest factory is a written one-parameter block, one level deep.
> The rc writes all thirteen keys and every `limits:` and `theme:` key;
> `` `inherit `` and `` `set v `` state retention or override explicitly.
> `()` is empty options only without required keys, as in a grant profile.
> Collection keys remain data; written `handlers:` maps are checked arm by
> arm in separate regions everywhere, bound or computed maps by one equation.
> The rc and manifest decoders retain value-shape, domain and installation
> checks, not result-shape or keyset checks. The table still never becomes a
> unified record type; the row and spread decisions below stand.

> **Amended 2026-11-11 — Live return contracts.** Generate on `Solver`,
> settle every remaining elaboration decision into `Settled`, hold the return
> contract live, close gates, nested tables and errors into `Solution`, then
> freeze by readback. Skip the hold if settling reported errors. A contract
> is a use of the returned value: it can fix weak types, but cannot select a
> `let` mode or call split, enter a region or open a hole.
>
> Fields use `equate_held`; factory equations propagate through the same live
> solver. RC and manifest `handlers:` use `Holds::Handlers`, one equation
> against `Map(U([String] → Command))`, with no per-field arm hold or manifest
> dependency. Records are refused with the map spelling. These equations
> reach decoder admission sites before freezing; persistent installation
> still vets each handler. `within` checks a written map entry by entry for
> named diagnostics, any other value by the same equation, with no runtime vet.
>
> The walk re-reads row tails after each field. Afterwards, keysets are judged
> on final types and only fields unseen by the walk are held on scratch,
> without replaying live clashes. Contract equations introduce ground types
> apart from fresh variables used once, so those revealed fields need no
> further solving.
> There is no repeated inference or fixpoint. Nested tables remain queued
> scratch judgements at close, after live holds. Variable returns and
> unresolved field/member types retain runtime checks. The table itself
> still never becomes a unified record type; the scratch-only return
> ascription clause below is superseded.

# A table never enters the unifier

**A declared table never enters the unifier, and a row slot is a label and a
type.** A form's options are consulted key by written key at the form; a
contract file's return is ascribed against its table after inference
finishes; the runtime doors keep judging what no rule checked. With no table
left to type, presence flags have no purpose, so they go: a record's spread is
an *update* of one base, and rows are the textbook Rémy rows.

## What was decided

- **A form's options are syntax.** `within` and `grant` write their option
  names in their own bracket; each value is held at the type its table gives
  that name. No record type is built for the bracket, so a bound bundle, a map,
  a spread and a repeated name are parse errors, each with its own sentence.
- **A contract file is ascribed after inference.** An rc file, a plugin
  manifest and a capability profile are held to their table in a scratch copy
  of the unifier, on a finished result that flows nowhere else, as ML ascribes
  a signature (`ascribe` in `contract.rs`). A return typed at a variable, and a
  manifest factory, stay on the runtime door. `()` is the empty keyset.
- **The deletions.** `check_one_optional_type`, `condition()`, `Clash`,
  `ContractClash` (T0025, retired and never renumbered), and the gate in
  `typecheck()`. The door existed because declared tables were the only
  construct putting a ground payload beside a variable flag; once no table
  reaches the unifier, nothing does.
- **No presence flags.** `Row ::= Empty | Extend(Label, Ty, Row) | Var`. The
  `Field` enum, `PresenceVar`, the unifier's flag store and their traversals in
  generalisation, schemes, keys and printing are deleted. A field met against
  `Empty` is a direct error — *no field `l` in this record* or *this record
  needs `l`* — where it was a peel.
- **The spread is an update.** `[...$r, k₁: v₁, …, kₙ: vₙ]` takes one spread,
  first, with distinct `kᵢ`. Given `$r : [k₁: β₁, …, kₙ: βₙ | ρ]`, all fresh,
  the result is `[k₁: A₁, …, kₙ: Aₙ | ρ]`: a field may change its type, and a
  spread never adds one. The parser refuses a spread that is not first and a
  second spread.
- **The error says the three idioms.** `Reason::RecordUpdate`: *`$cfg` has no
  field `tokne` to update — a spread replaces fields its record already has
  (did you mean `token`?)*; when no field is within edit distance 2, it offers
  the idioms instead — give the record the field from the start, nest it
  (`[cfg: $cfg, total: …]`), or make `$cfg` a map (`[...$cfg, "total": …]`).

## Why

Flags bought two things: a type for a form's options, and a polymorphic type
for the put. The first is gone — options are syntax — and the second was
never used to add a field in code: the two real sites
(`examples/atomic-update`, `exarch/data/edit-replace.md`) update a field that
exists. The sites that extended a record were documentation and tests.

With flags, order-independence rested on *confinement*: every `Field::Var`
payload occurring nowhere but beside its own flag, an invariant two functions
had to re-establish and a cross-table condition guarded. Without them the
algebra is unitary on its own and the invariant has no referent. An explicit
field already beat a spread wherever it sat, so a trailing base
`[k: v, ...$b]` meant `[...$b, k: v]`; spread-first only respells it. Elm's
`{ r | k = v }` is the whole feature.

## Rejected

Scoped labels, and extension with flags. A record that needs a field it
lacks is a nested record, a field given from the start, or a map.

Supersedes [[decisions/260921_a-field-is-a-flag-and-a-type|a-field-is-a-flag-and-a-type]]
and [[decisions/260921_unitarity-lives-in-the-term-rules|unitarity-lives-in-the-term-rules]],
and narrows [[decisions/260912_absence-is-merged-not-defaulted|absence-is-merged-not-defaulted]]
further. See [[design/row-types|row-types]] and
[[internals/type-inference|type-inference]].
