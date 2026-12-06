---
verified_at_commit: 25924ab9
verified_at_date: 2026-12-06
anchors: [Unifier, Generator, SchemeId, check_graph, Scheme, Closed, Site, SiteSealer, bind_rhs, apply_args, file_options, check_options, check_option, generalize, instantiate, import_closed, unify_producers, unify_row, snapshot_closed, snapshot_site, SessionSchemes]
---

# Type inference: single-pass Algorithm J over a ranked type graph

**One syntax-directed pass (`Generator`) mutates a first-order union-find type
graph (`Unifier`) and builds checked CBPV IR directly.** Hindley–Milner
inference runs over the CBPV [[map/core/ir|IR]], after surface
[[map/core/elaboration|elaboration]]. The architecture is fixed by
[[decisions/261206_single-pass-graph-hm|single-pass graph HM]];
[[design/types|types]] states the type language, and
[[map/core/typecheck|typecheck]] locates its implementation.

## Single-pass inference builds checked IR directly

`Generator` owns `Unifier` directly, returning `(TyId, Val)` or `(CompId, Comp)`
from every inference rule with no pending IR phase or readback pass.

- **Application is plain CBPV `C-App`.** `apply_args` chains left-to-right arrow
  equations `head ≐ param_ty → res` directly, checking non-block arguments
  before literal `{ … }` block arguments (`argument_order`) so sibling arguments
  can guide block parameter types, then restoring source order. A computation
  returning a block (`Returns {A → C}`) must be bound or forced explicitly.
- **Checking lambdas.** Checking a lambda against an expected computation
  equates `expected ≐ A → D` with fresh `A` and `D`, then checks the body under
  the monomorphic parameter `A`.
- **Joins unify in source order.** Each arm of `if`, `case`, `try`, and `?` is
  checked against a fresh result and equated with the join; arguments and
  handler arms unify directly without implicit capture.
- **Key form selects projection immediately.** A written label demands a record
  slot, a literal position a list, and a computed string a map
  ([[decisions/261102_a-written-key-is-a-name|a written key is a name]]).
- **Bare head classification depends only on Σ and lexical bindings:** binding,
  value builtin, base frame, or external. A base-frame call has result `Command`
  and takes the in-shell gate; every other command name takes the external gate,
  handled or not (handled-name sets serve diagnostics only). A bound head is
  equated with a thunk (`Reason::Head`); an unbound `$name` is T0071.
- **Boundary calls stamp a placeholder.** Boundary `Exec`s call
  `pending_site(result_ty)`, allocating a distinct `Site::placeholder()` and
  recording `(Arc<Site>, TyId)` in `pending_sites`, so end-of-unit sealing runs
  only when a unit actually contains a boundary call.

## Eager binding-mode selection

**`bind_rhs` decides a binding's mode immediately from the RHS's resolved
computation head (`CompHead`).** It governs local `let`s, top-level `Define`s,
hoisted `!{…}`, and `guard`'s acquisition.

- `CompHead::Fun(..)` boxes the residual lambda as `U C` and runs the RHS.
- `CompHead::Return(GradeHead::Output, _)` wraps the RHS immediately in
  `Capture + Decode` (`captured_string`) and binds `String`; for `guard`, wraps
  the forced acquisition as `{ capture (force acquire) to d. decode d }`.
- `CompHead::Return(GradeHead::Value, ty)` runs the RHS and binds `ty`.
- `CompHead::Return(GradeHead::Free(g), ty)` binds `g := Value`, runs the RHS,
  and binds `ty`. Any payload whose head or kind already excludes `Unit` has
  already bound `g := Value` through `grade_watchers`.
- `CompHead::Free` unifies the RHS with `F^p α` (`Reason::Binding`), runs the
  RHS, and binds `α`.

`bind_rhs` reads only the RHS head, never later uses of the bound name:
demanding `String` from a bound variable never selects capture.

## Ranked graph union-find and generalisation

**Every type node in `Unifier` — both variables and constructors across value
types, computation types, rows, and grades — is a ranked slot in one union-find
arena.**

- **Ranks govern sharing and generalisation.** Rank `0` is unit/weak, `1..` is
  region depth, and `GENERIC` (`u32::MAX`) marks generalised subgraphs. Fresh
  nodes take the current rank; merging keeps the minimum rank and lowers
  reachable nodes.
- **Atomic undo trail.** `unify_ty`, `unify_comp`, and `unify_row` record slot
  writes and `grade_watchers` edits on a trail and roll back completely on
  `Err`, so a failed equation leaves the graph clean.
- **Hopcroft–Karp / Huet union-before-recurse terminates all data-guarded
  cycles in `O(α(n))`.** Compound constructors (`List`, `Map`, `Handle`,
  `Thunk`, `Return`, `Fun`, and `Record`/`Variant` wrapper nodes before
  `unify_row`) union their roots before recursing on children, unifying
  value-anchored and computation-anchored representations of the same regular
  tree directly.
- **Data-guarded recursion and finite row spines.** `refuse_data_free_cycle`
  forbids cycles crossing only `U`, `→`, `F`, and `Handle` (`CyclicType`,
  T0073); productive recursion through `List`, `Map`, `Record`, or `Variant` is
  admitted ([[decisions/260930_recursion-is-guarded-by-data|data-guarded recursion]]).
  `unify_row` aligns finite row spines in one pass (Leijen 2005): the *i*-th
  occurrence of a label pairs with the *i*-th on the other side, and each open
  tail takes the other side's leftovers over at most one fresh tail. Leftovers
  over one shared tail are refused (`RecursiveRow`); a label against an empty
  row is an error, not implicit extension ([[design/row-types|row types]]).
- **Kinds and producer grades.** Kinds form a chain
  (`number ⊂ comparable ⊂ scalar ⊂ data ⊂ any`) and unite at the smaller; deep
  kinds constrain reachable types and rows. `unify_producers` enforces
  `F^w A ⇒ A = Unit` before aliasing grades; `grade_watchers` on `FreeTy` nodes
  entail `Value` as soon as a payload's head or kind excludes `Unit` (lowering
  the payload to the grade's rank, never conversely). `MAX_UNIFY_DEPTH` (512)
  bounds unification recursion depth (`TypeTooDeep`).
- **Rank-based `generalize` and `instantiate`.** `let_` enters a region
  (`rank + 1`), checks the RHS, runs `bind_rhs` and `collect_pattern`, exits
  back to `rank`, and calls `generalize` on each binder to mark every reachable
  node with `rank > current_rank` as `GENERIC`, returning a `SchemeId`.
  Non-generalisable binders (such as lambda parameters) wrap their `TyId` via
  `monomorphic`. At use sites, `instantiate` takes a `SchemeId` and copies only
  the `GENERIC` subgraph at the current rank (registering fresh grade watchers
  on copied producers) while sharing `rank <= current_rank` nodes directly.
  There is no value restriction and no environment free-variable scan.
- **Recursive groups.** `rec_group` checks a mutually recursive group once in
  its own region at its first projection, binds members monomorphically while
  checking, generalises each member on region exit, and caches the group's
  member `SchemeId`s and checked `Arc<GroupNode>` by source `Arc` identity;
  every projection instantiates its member's `SchemeId`.

## Weakness is rank zero and shared flat type graphs

**A boundary result has one type per unit because `mark_weak` lowers its nodes
to rank `0`, and no `let` generalises rank `0`.** `WeakSource` carries
diagnostic provenance; merging lowers whatever meets a rank-zero node to rank
`0` ([[decisions/260930_a-let-generalises-what-is-not-weak|a let generalises what is not weak]]).

- **`Scheme` (`Closed`) and `Site` share one flat node-graph representation
  (`Arc<[Node]>` + `root: Id`), validated by `check_graph`.** Free value,
  computation, and open-row nodes carry inline `kind`, `deep`, and `weak`
  (`rank == 0`) metadata; cycles are direct `Id` back-edges. Grades are always
  quantified in snapshotted schemes.
- **Importing closed schemes.** `import_closed` loads a `Closed` graph into the
  live `Unifier` as a `SchemeId`, allocating `weak == true` nodes at rank `0`
  (with `WeakSource::Residual`) and `weak == false` nodes at `GENERIC`,
  preserving kinds, deep bits, and sharing
  ([[invariants/schemes-leave-closed|schemes leave closed]]).
- **Cross-unit weak admissibility.** `TyEnv` keeps `(SchemeId, Option<Closed>)`
  for imported session bindings that carry weak nodes. `note_residual_use`
  refuses a stored name once per unit if `Closed::delays_weak` reaches a
  `weak == true` node beneath `Shape::Thunk` or `Shape::Handle` (covering
  arguments, results, and shared cyclic nodes judged in both data and delayed
  contexts). Existing first-order residual data instead enters `residual_uses`,
  becoming a `Toplevel.admits` site checked before execution. A decided function
  beside undecided data is allowed.

## Host-file options checked inline

**A declared option table is checked key by written key during the single
inference pass, never unified as a record type (SPEC §15.3).**

- `file_options` follows elaborated binds and sequences in their lexical
  environment to the written tail. A written record enters `check_options`; a
  variable, spread, or computed result is T0077; a trailing `let` is T0077; an
  empty file reads as `()`.
- `check_options` checks each key with `check_option`, diagnosing unknown,
  refused, and duplicate keys plus missing required keys (one T0081 per table).
  `Holds::At` constrains field values via `equate_held`, reaching decoder
  admission sites before end-of-unit sealing; `Holds::Table` recurses on nested
  record literals (anything else is T0079).
- All twelve rc keys and all nested `limits:` and `theme:` keys are required
  (`` `inherit `` / `` `set v ``); a manifest requires `name` and admits a
  written one-parameter factory one level deep; a grant profile requires no key.
- `Holds::Handlers` checks a written map entry by entry through `install_arm`
  in its own region (rc, manifest, and `within` alike); any other value meets
  `Map(U([String] → Command))` via `Reason::Handlers`. `Holds::CatchAll` uses
  the catch-all arm rule directly. Only a written `within` map supplies handled
  names for body diagnostics.
- Rc `prompt:`/`startup:` and manifest `hooks:`/`keybindings:` remain
  `Holds::Decoded`, vetted at installation.

## End-of-unit finalisation and site sealing

A unit is `typecheck` or one of the one-shot entries `arm_stands_in` and
`binding_value_scheme`.

- **Seeding.** `Generator::seeded` imports `SessionSchemes` bindings via
  `import_closed` (scheme-less captured block locals in hook/handler closure
  re-inference receive fresh rank-zero nodes with `WeakSource::Host`), handled
  names for diagnostics only, and the host's `Manifest`.
- **Unit finish (`Generator::finish`).** Checks deferred argv `gates` against
  final resolved heads (refusing `Unit` at base-frame boundaries and every
  `RefusedArg` at external boundaries, handled or not; still-free heads stay a
  runtime check), attaches `unit_reads` notes to matching-span errors, and
  returns errors stably sorted by span. A unit with errors is discarded whole
  without snapshotting or sealing.
- **Module exports.** For `Unit::Module`, `undecided_exports` refuses any public
  definition reaching a free rank-zero node (`UndecidedExport`), naming the
  boundary provenance.
- **Snapshotting and sealing.** On success, `typecheck` mints one `UnitId`,
  snapshots each `Phrase::Define`'s live `SchemeId`s into `Closed` schemes via
  `snapshot_closed`, snapshots `residual_uses` into `Toplevel.admits` via
  `snapshot_site`, and — when `pending_sites` is non-empty — runs `SiteSealer`
  over the checked phrases to replace every `Site::placeholder()` (matched by
  `Arc::ptr_eq` against `pending_sites`) with a sealed `Site` (memoising
  `GroupNode`s by `Arc` identity).
- **One-shot entries.** `arm_stands_in` checks a persistent handler in a region
  and calls `finish`, returning only a verdict. `binding_value_scheme` checks a
  hook body in a region, generalises its thunk at rank zero, calls `finish`, and
  returns `snapshot_closed` on success.
- **Idempotence.** Re-checking an already-checked tree accepts it and inserts no
  further capture/decode; raw node IDs are not canonical across runs.

See [[related/omnidirectional-type-inference|the omnidirectional comparison]]
and `docs/SPEC.md` §§17.3–17.9.
