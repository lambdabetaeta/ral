---
verified_at_commit: b1ae6b5a
verified_at_date: 2026-12-10
anchors: [Unifier, Generator, SolvedUnit, Rank, SchemeId, Graph, Scheme, Site, SiteMap, bind_rhs, comp_in, Expected, generalizing, apply_args, file_options, check_options, check_option, check_val, unify_as, unify_comp_as, TypeRule, generalize, instantiate, import_scheme, unify_producers, unify_row, snapshot_scheme, snapshot_site, SessionSchemes]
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
from every inference rule.

- **Application is plain CBPV `C-App`.** `apply_args` chains left-to-right arrow
  equations `head ≐ param_ty → res` directly, checking non-block arguments
  before literal `{ … }` block arguments (`argument_order`) so sibling arguments
  can guide block parameter types, then restoring source order. A computation
  returning a block (`Returns {A → C}`) must be bound or forced explicitly;
  applying one is refused under `Reason::CallsReturnedBlock`, whose hint shows
  both spellings.
- **Checking is bidirectional through tail positions (`comp_in`,
  `Expected`).** A lambda checked against `expected` equates it with `A → D`
  before its body; a `Bind` or `Seq` hands `expected` to its rest; `if`,
  `case`, `try`, `guard`, `within`, `grant` and `gather` make it their join
  target. Discarded statements, pipeline stages, and scope bodies supply a
  ready-producer expectation (`F^g α`) upfront so shape clashes land at the
  offending tail leaf. Any other computation is synthesised and then meets
  `expected`.
- **Each arm meets the join as soon as it is checked (`join_arms`,
  `check_arm`).** A later arm, and a `let` inside it, sees what the context and
  the earlier arms decided. The target is the context's expectation, or a
  fresh computation. If the context fixed the head of the target's value
  before the first arm, every arm answers to the context's reason (the rc's
  type, by its keys); otherwise the first arm shapes the target and each later
  arm answers to its peers, under the join's reason. No `Reason` variant
  decides it. Handler arms (`Generator::arm`) use the same
  `check_arm`/`check_block` rule against a fresh producer before equating it
  with `Command` at the arm's span (SPEC §17.7). Written record, map, option,
  and handler fields are checked in source-span order (`in_span_order`) while
  preserving canonical label order on record rows.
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
  keying `(Arc<Site>, TyId)` by address in `pending_sites`, so end-of-unit
  sealing runs only when a unit actually contains a boundary call.
- **Redirect operands are scalars.** Each operand meets a fresh `scalar`
  variable (`Reason::RedirectOperand`), since the runtime renders it as text.

## Eager binding-mode selection

**`bind_rhs` decides a binding's mode once, from the RHS's resolved
computation head (`CompHead`)**, for local `let`s, top-level `Define`s,
hoisted `!{…}`, and `guard`'s acquisition. The rule and its left-to-right
consequence live in [[design/capture|grades and capture]].

- A command RHS is wrapped in `Capture + Decode` (`captured_string`); for
  `guard`, the forced acquisition is wrapped as
  `{ capture (force acquire) to d. decode d }`.
- **The one guess is recorded.** When the head is still `CompHead::Free`,
  `bind_rhs` equates it with `F^p α` and records the binding's span and head
  in `commitments`. A later shape clash on that computation returns its
  witness span on `UnifyError.committed_at` (even beneath arrows or thunks)
  and sets `TypeError.committed`, so the diagnostic cites the binding and
  suggests reordering.

## Ranked graph union-find and generalisation

**Every type node in `Unifier` — both variables and constructors across value
types, computation types, rows, and grades — is a ranked slot in one union-find
arena.**

- **Ranks govern sharing and generalisation.** Every root carries a `Rank` sum
  (`Weak(WeakSource)`, `Region(NonZeroU32)` starting at `TOP = 1` at the unit
  top level and `2..` inside regions, or `Generic`), coupling weak status with
  its provenance by type. Fresh nodes take `Rank::Region(self.rank)`; merging
  takes `Rank::meet` (keeping the left `WeakSource` when both are weak) and
  lowers reachable `Region` nodes across all four sorts.
- **Atomic undo trail.** `unify_ty`, `unify_comp`, and `unify_row` record slot
  writes and `grade_watchers` edits on a trail and roll back completely on
  `Err`, so a failed equation leaves the graph clean.
- **Union by size under a path-compressing `find`.** The surviving
  description is chosen independently of which slot becomes the root.
- **Hopcroft–Karp / Huet union-before-recurse terminates equi-recursive
  unification.** Compound constructors (`List`, `Map`, `Handle`, `Thunk`,
  `Return`, `Fun`, and `Record`/`Variant` wrapper nodes before `unify_row`)
  union their roots before recursing on children, so each union removes a
  class and value-anchored and computation-anchored representations of the
  same regular tree unify directly. Every bind and merge also walks the
  structure involved (cycle, depth and kind checks), so one step is linear in
  that structure.
- **Data-guarded recursion and finite row spines.** `refuse_data_free_cycle`
  forbids cycles crossing only `U`, `→`, `F`, and `Handle` (`CyclicType`,
  T0073), at each bind and, through `refuse_data_free_merge`, before two
  non-data constructors merge, checking both directions so the verdict does
  not depend on which root survives; productive recursion through `List`, `Map`, `Record`, or `Variant` is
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
  the payload to the grade's rank, never conversely). `unify_producers` unifies
  payloads, re-checks the clash, then joins grades; a mismatch the payloads
  caused keeps their own clash (`UnifyError::payload`). `MAX_UNIFY_DEPTH` (512)
  bounds unification depth (`TypeTooDeep`); `dag_height` and deep-kind
  `DataWalk` use untrailed generation-stamped dense per-sort scratch vectors on
  `Unifier` (`O(1)` stamp advance, `O(|subgraph|)` work, counting back-edges as
  leaves).
- **Rank-based `generalize` and `instantiate`.** The `generalizing` combinator
  enters a region (`rank + 1`), runs its body, exits back to `rank`, and calls
  `generalize` on each type the body names, marking every reachable node with
  `rank > current_rank` as `Rank::Generic` and returning a `SchemeId`; no region
  exists without its generalisation. `let_` runs `bind_rhs` and
  `collect_pattern` inside it.
  Non-generalisable binders (such as lambda parameters) wrap their `TyId` via
  `monomorphic`. At use sites, `instantiate` takes a `SchemeId` and copies only
  the `Rank::Generic` subgraph at the current rank (registering fresh grade watchers
  on copied producers) while sharing `rank <= current_rank` nodes directly.
  There is no value restriction and no environment free-variable scan.
- **Recursive groups.** `rec_group` checks a mutually recursive group once
  under `generalizing` at its first projection, binds members monomorphically
  while checking, generalises each member on region exit, and caches the
  group's member `SchemeId`s and checked `Arc<GroupNode>` by source `Arc`
  identity; every projection instantiates its member's `SchemeId`.

## Weakness is `Rank::Weak`; types leave as checked graphs

**A boundary result has one type per unit because `mark_weak` lowers its nodes
to `Rank::Weak(source)`, and no `let` generalises `Rank::Weak`.** Top-level
unknowns sit at `Rank::Region(TOP)` (`1`), so every weak node comes from
`mark_weak` or `import_scheme` and carries its `WeakSource` (`Boundary` or
`Residual`) inline in `Rank::Weak`; failed equations capture weak provenance
at the clashing nodes themselves (`UnifyError.weak`). Merging lowers whatever
meets a weak node to `Rank::Weak`.

- **Schemes, sites and diagnostics are one checked `Graph`**
  ([[invariants/schemes-leave-closed|schemes leave closed]]). Snapshotting
  writes `weak` exactly for `Rank::Weak` free nodes. A free grade stays
  quantified, weak or not: it sits over a payload admitting `Unit`, where
  either grade is sound, so each use may choose its own.
- **Importing schemes.** `import_scheme` loads a `Scheme` into the live
  `Unifier` as a `SchemeId`, allocating `weak` nodes at `Rank::Weak(Residual)` and
  everything else at `Rank::Generic`, preserving kinds,
  deep bits, and sharing; a curried arrow spine is imported by a loop.
  `Generator` imports each builtin's declared scheme once per unit
  (`builtin_scheme`).
- **Diagnostics snapshot what they show.** `show_tys`/`show_comps` freeze
  every type a diagnostic prints into one multi-root `Graph`, so a variable
  they share is one node with one name; `explain.rs` matches graph shapes.
- **Cross-unit weak admissibility.** `TyEnv` keeps `(SchemeId, BindingOrigin)`
  in one per-scope map, recording `BindingOrigin::Residual(Arc<Scheme>)` for
  imported session bindings that carry weak nodes (alongside `Recursive` and
  `Called`). `note_residual_use` refuses a stored name once per unit if `delays_weak`
  reaches a weak node beneath `ValShape::Thunk` or `ValShape::Handle` (covering
  arguments, results, and shared cyclic nodes judged in both data and delayed
  contexts). Existing first-order residual data instead enters `residual_uses`,
  becoming a `Toplevel.admits` site checked before execution. A decided function
  beside undecided data is allowed.

## Host-file options checked inline

**A total table is a closed record type, met by the single inference pass; a
partial table is checked key by written key, never unified as a record type
(SPEC §15.3).** A literal is checked key by key in either case, which changes
blame, not acceptance.

- A total table's file (the rc) has its last phrase checked by `comp_in`
  against a producer of `declared(|b| table.ty(b))` under
  `Reason::Declared(table)`, so binds, sequences and every join arm thread
  the expected type to the tail. A record literal or `()` there enters
  `check_options`, each key checked against its field of that type
  (`field_of`: read, not met), so a literal makes exactly a whole meet's
  equations. Any other value is synthesised, and `meet` makes one producer
  equation (`table::unify_comp_as`): a producers' clash keeps its payloads'
  own (`UnifyError::payload`), and under the table that clash is worded by
  the key that clashed. A trailing `let` is T0077; an empty file is one T0081
  naming every key.
- A partial table's file (a capability profile) goes through `file_options`,
  which follows elaborated binds and sequences in their lexical environment to
  the written tail. A written record enters `check_options`; a variable,
  spread, or computed result is T0077; a trailing `let` is T0077; an empty
  file reads as `()`.
- `check_options` checks each key with `check_option`, diagnosing unknown,
  refused, and duplicate keys, and, for a total table, missing keys (one
  T0081 per table). A partial sub-table recurses on a record literal and
  refuses any other value (T0079); a written handler map is checked arm by
  arm (below). Every other key is held to its type
  (`key_ty`: its field of the instance, or else its own declared type) by
  `check_val`, under the reason `Key::why` gives it, so each written value
  reaches decoder admission sites before end-of-unit sealing:
  - a record literal or `()` at a total sub-table is checked key by key, so
    `limits: ()` is one T0081 naming its keys; a table written anywhere
    within the value answers key by key in the same way;
  - a list literal held to `[T]` is checked element by element against `T`.
    An element of a list of tables answers to its table, any other to the
    key. So a grant's `allow:`, a manifest's `hooks:` and `keybindings:`, and
    the rc's `plugins:`, written without a spread, report a clash at its
    element;
  - any other value is synthesised, owing one equation with its type. A list
    with a spread is such a value: the elaborator hoists it, and it meets
    the key's type whole, at the list.

  The equations a key's value owes (`Owed`) are made as one transaction
  (`equate_as`): the first to clash is reported at its element, and none of
  them holds. A list with no expectation synthesises its elements against
  one another (`ListElem`).
- **One dispatch words a clash: `table::unify_as`.** It is `unify_ty`, a clash
  refined by its reason (`refine`): a table's reason by the first key whose
  field clashed (`table_clash`), recursively; a list of tables' the same,
  beneath two lists; a vocabulary's by the innermost vocabulary whose payload
  clashed; any other reason words the clash itself. Key checks and list
  elements share it. `meet` and a held join arm (`equate_comp_as`) go through
  `table::unify_comp_as`, its computation form, which under a table hands two
  producers' payload clash to `table_clash`.
- **A key's type is a `TypeRule`, `fn(&mut Binders) -> Ty`, as a builtin's
  is.** `Generator::declared` closes it with `Binders::close`, imports it and
  instantiates it at each occurrence, so a key's type may draw variables. A
  table's type is spelled once, `Table::ty`, the closed record of each key's
  `Key::ty`, and is closed as one scheme. Lowering gives each occurrence its
  own node and shares only a binder, so no use's witness speaks for another
  occurrence. A vocabulary's row is drawn under the same binders.
- **A hook handler's grade alone is free.** One instance types every element
  of a list, so a type variable in the manifest's type would be shared by
  every plugin; each event fixes its handler's result instead, and the
  manifest's key rules quantify grades only. A fresh `return ()` joins either
  grade; two unit handlers of one event whose grades are fixed to a command
  and a value clash, and the hint offers `return ()`. A `` `set `` startup
  block leaves its grade and result free; a prompt block returns `String`.
- Every rc key and every nested `limits:` and `theme:` key is present
  (`` `inherit `` / `` `set v ``); a grant profile needs no key.
- `Holds::Handlers` checks a written map entry by entry in source-span order
  through `Generator::arm` (rc and `within` alike); any other value
  meets `Map(U([String] → Command))`. `Holds::CatchAll` uses `Generator::arm`
  with `Arm::CatchAll`. Only a written `within` map supplies handled names for
  body diagnostics.
- `env:` is `Map String` in the rc and `within`. `handlers:` and `env:` refuse
  under `Reason::Collection`, whose record and list hints are one function.
- Rc `plugins:` is `[Manifest]`. A manifest's `hooks:` is a list of the
  hook-event vocabulary, each tag's payload a handler of its event's payload
  returning its event's result; `keybindings:` is a list of one closed record
  `[guard, handler, key]`, its guard `` `always `` or `` `when regex ``.

## End-of-unit finalisation and site sealing

A unit is one `typecheck` session.

- **Seeding.** `Generator::seeded` imports every `SessionSchemes` binding via
  `import_scheme` (every session binding carries its checker's scheme), handled
  names for diagnostics only, and the host's `Manifest`.
- **Unit finish (`Generator::finish`).** Consumes `Generator` by value into
  `Result<SolvedUnit, Vec<TypeError>>`, checking deferred argv `gates` against
  final resolved heads (refusing `Unit` at base-frame boundaries and every
  `RefusedArg` at external boundaries, handled or not; still-free heads stay a
  runtime check), attaching `unit_reads` notes to matching-span errors, and
  returning errors stably sorted by span. Because `SolvedUnit` is produced only
  on `Ok`, a failed unit cannot be snapshotted or sealed.
- **Module exports.** For `Unit::Module`, `undecided_exports` refuses any public
  definition reaching a free weak node (`UndecidedExport`), naming its
  provenance.
- **Snapshotting and sealing.** On success, `typecheck` mints one `UnitId`,
  snapshots each `Phrase::Define`'s live `SchemeId`s with `snapshot_scheme`,
  snapshots `residual_uses` into `Toplevel.admits` with `snapshot_site`, and —
  when `pending_sites` is non-empty — rebuilds the checked phrases through
  `ir::SiteMap`, whose closure looks each placeholder up by address and
  snapshots its sealed `Site`; an unknown placeholder is a checker bug. A
  recursive group is rebuilt once, so its projections share one image.
- **No check at installation.** A hook or persistent handler is checked at its
  key's type: in the rc where written, and for a manifest at the rc's
  `plugins:` element, since a plugin's function is inferred in its module and
  its result met with the manifest's type where the rc applies it.
  Installation trusts that check and infers nothing
  ([[map/core/shell-state|shell state]]).
- **Idempotence.** Re-checking an already-checked tree accepts it and inserts no
  further capture/decode; raw node IDs are not canonical across runs.

See [[related/omnidirectional-type-inference|the omnidirectional comparison]]
and `docs/SPEC.md` §§17.3–17.9.
