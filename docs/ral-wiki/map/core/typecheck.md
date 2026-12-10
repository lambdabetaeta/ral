---
generated_at_commit: 4b1619ac
generated_at_date: 2026-12-09
covers_paths: [core/src/typecheck/, core/src/typecheck.rs]
---

# Map: core / typecheck

**`core/src/typecheck/` runs single-pass Algorithm J over a ranked graph
unifier (`Unifier`), building checked CBPV IR directly.** The algorithm is
[[internals/type-inference|type inference]]; the architectural decision is
[[decisions/261206_single-pass-graph-hm|single-pass graph HM]].

## Entry points

`core/src/typecheck.rs` owns the inference sessions, export checks, and
end-of-unit site sealing.

- `typecheck(phrases, SessionSchemes, Unit)` seeds a `Generator`, runs
  `phrases` in one pass, and calls `Generator::finish` to check deferred argv
  gates and sort errors. `Unit::{Script, Host(&'static Table), Module}` states
  the unit's purpose: `Host` checks its tail against a table (SPEC §15.3) —
  a total table's as any value of its type, a partial table's as its
  clauses written out; `Module` runs `undecided_exports` after `finish`, refusing any public
  definition reaching a free weak node (`UndecidedExport { name, scheme,
  source }`). Only on success does `typecheck` mint one `UnitId`, snapshot
  `Define` schemes (`snapshot_scheme`), snapshot `residual_uses` into
  `Toplevel.admits` (`snapshot_site`), and — when `pending_sites` is non-empty —
  seal every `Site::placeholder()` through `ir::SiteMap`: the checker supplies
  only the closure, which looks a placeholder up by address in
  `pending_sites` and panics on one it did not mint. No checked tree escapes a
  refused unit. Re-checking a checked tree accepts it and inserts no further
  elaboration; raw node ids are not canonical, so the two trees need not be
  `==`.
- `SessionSchemes` carries `bindings: Vec<(String, Option<Arc<Scheme>>)>`,
  `handled: Vec<String>` for diagnostics only, and the host's `Manifest`.
  `Generator::seeded` imports every binding via `Unifier::import_scheme`;
  scheme-less captured block locals during hook or handler closure
  re-inference receive one weak monomorphic node (`WeakSource::Host`).
- `bake_prelude` checks against the manifest and returns the annotated prelude,
  whose definitions carry their schemes; there is no separate scheme blob.
- `arm_stands_in(name, comp, schemes)` checks a persistent handler against
  `U([String] → Command)` and calls `finish`, returning only an install verdict
  (`within` needs no runtime vet). `binding_value_scheme` checks a hook body
  under `generalizing`, calls `finish`, and exports its `snapshot_scheme` on
  success. `takes` tests whether a block scheme unifies with an `n`-argument
  producer.

## Single-pass inference

`generate.rs` and `generate/` build checked `Comp` and `Val` directly alongside
their `CompId`/`TyId` nodes in `Unifier`.

- `generate.rs`: `Generator` owns `Unifier`, `env: TyEnv`, `builtins: Manifest`,
  `errors`, `gates`, `unit_reads`, `commitments`, `pending_sites` (keyed by
  `Arc::as_ptr`), `rec_groups` (pinning the source `Arc<GroupNode>` alongside
  its member schemes and checked node), `builtin_schemes` (each builtin's
  declared scheme, imported once per unit), `residual_uses`, and
  `synth_counter`. `comp_in(comp, Expected)` is the one judgement: `comp`
  synthesises (`None`), `check` hands an expected type through tail positions
  (`Some((expected, why))`), and `statement` checks against a fresh ready
  producer (`DiscardedValueShape`, enriched with `discarded_builtin_arity` in
  `meet`). The `generalizing` combinator runs a body in a fresh region and
  generalises the types it names as the region closes; `bind_pattern` (under
  `let_`), `rec_group` and `binding_value_scheme` use it. `bind_rhs` decides a
  binding's `BindMode::{Run, Capture}` from `CompHead`
  ([[design/capture|grades and capture]]) and records its one guess in
  `commitments`; `held` attaches the matching `Commitment` and clash-site
  `WeakSource` reported on `UnifyError`. `note_residual_use` refuses a stored
  name once per unit if its scheme's `delays_weak` reaches a weak node beneath a
  thunk or handle; accepted data residuals enter `residual_uses` for
  `Toplevel.admits` ([[invariants/schemes-leave-closed|scheme invariants]]).
  `finish` consumes `Generator` by value into `Result<SolvedUnit,
  Vec<TypeError>>` (asserting `rank == TOP`, checking deferred argv `gates`,
  attaching `unit_reads` notes on error, and sorting errors stably by span),
  exposing `u`, `pending_sites`, and `residual_uses` only on an error-free unit.
- `generate/call.rs`: plain CBPV `C-App` (`apply_args` chains `head ≐ param_ty
  → res` left-to-right under `Reason::Call`, `Reason::LetRecSelf` for a
  recursive call, or `Reason::CallsReturnedBlock` when the head returns a
  block, checking non-block arguments before literal `Val::Thunk` blocks via
  `argument_order` and restoring source order). `head_class` follows binding →
  value builtin → base frame → external, consulting Σ (`self.builtins`) and
  lexical bindings alone. A bound head emits `Exec` directly (refusing spread
  with `SpreadHead::Applied`); a base-frame call has result `Command`. A
  boundary row yields a `Boundary` (its pending site and the arguments still
  awaited), and `builtin_exec` builds every builtin call from it, η-expanding a
  partial boundary. `head_class` borrows rows from a manifest clone, which
  shares them and their scheme caches. `argv` queues single-element gates;
  `arm` checks a handler against `Arm::params` and a fresh producer before
  equating with `Command` at the arm's span.
- `generate/data.rs`: values, records, maps, primitives, updates, and indexing.
  Written record and map literals check fields in source-span order
  (`in_span_order`) while `record_val` builds its row in canonical label order.
  `Key::{Label, Position, Data}` immediately requires a record slot, list, or
  string-keyed map; duplicate static keys are diagnosed (`DuplicateField`)
  ([[decisions/261102_a-written-key-is-a-name|a written key is a name]]).
- `generate/control.rs`: joins, `if`, `case`, `try`, `guard`, pipelines,
  redirects, capture, and linked `Use`. `join_arms` takes the expected type
  or a fresh computation as its target and checks each `JoinArm` against it
  via `check_arm`/`check_block` as soon as the arm is reached. If the target
  produces a value whose head `inspect_ty_head` knows before the first arm,
  every arm answers to the context's reason (the rc's arms by its keys);
  otherwise each later arm answers to its peers, under the join's. `Use`
  imports and instantiates every public scheme in the module's checked `Toplevel`, returning
  `F` of their closed record. `Generator::guard` runs `acquire` through
  `scope_body` and `bind_rhs` (wrapping a command acquisition as
  `{ captured_string(Force(acquire)) }`), checks body against the join target,
  and checks release against `resource` plus `ExitCase::<ErrorRecord>::ty()`.
  Pipelines check each stage against a ready producer (`PipelineStageShape`),
  require non-final stages to write (a refused tail leaves the producer fresh,
  so this demand adds no second refusal), and refuse decoders mid-pipeline; stdout
  redirects retain payload at a fresh grade; `redirect_operands` holds each
  operand to kind `scalar` (`Reason::RedirectOperand`).
- `generate/scope.rs`: `within`, `grant`, options, audit, spawn, and gather.
  A host file's last phrase is checked by its table's totality (`phrases`
  in `generate.rs`):
  - **total** (the rc): `check` against a producer of
    `declared(|b| table.ty(b))` under `Reason::Declared(table)`, so `comp_in`
    threads binds, sequences and join arms to the tail. There a record
    literal or `()` is `written_options`, each key checked against its field
    of that type (`field_of`: read, not met) and typed `expected` with no
    second meet, so a literal makes exactly a whole meet's equations. Any
    other value is synthesised, and `meet` makes one producer equation
    through `table::unify_comp_as`, so `table_clash` receives the payloads'
    own clash (`UnifyError::payload`). A trailing `let` is T0077; an empty
    file is one T0081 naming every key.
  - **partial** (a capability profile): `file_options` follows elaborated
    binds and sequences to a written tail, else T0077.

  `check_options` checks keys in source-span order with `check_option` inline,
  and reports missing keys exactly when the table is total. `Holds::CatchAll`
  uses `arm` with `Arm::CatchAll`; `Holds::Handlers` checks a written map in
  source-span order via `arm`; a partial `Holds::Table` recurses on a record
  literal, any other value T0079. Every other key goes to `check_val`
  against `key_ty` (its field of the instance, else `declared(|b|
  key.ty(b))`) under `Key::why`:
  - a record literal or `()` under `Reason::Declared(t)` is
    `written_options`, so `limits: ()` is one T0081;
  - a list literal held to a list (`Unifier::inspect_list`) recurses on
    each element against the element type, under `Reason::Declared(table)`
    beneath `Reason::Each { table, .. }` and the key's reason otherwise;
  - anything else, a hoisted spread list included, is synthesised and pushes
    one `Owed` equation, its span, declared and found types and reason.

  `check_option` then makes the key's `Owed` equations as one transaction
  (`equate_as`, over `Unifier::transactional` and `table::unify_as`): the
  first clash is reported at its own span and none holds. `equate_comp_as`
  is `table::unify_comp_as` reported through `held`; a held join arm uses
  it. `Generator::declared` closes a `TypeRule` with `Binders::close`,
  imports and instantiates it, as a builtin's scheme is: the one place a
  declared type enters the unifier. `body_block` checks scope bodies against
  an upfront ready producer (`F^g α`), which `audit` and `spawn` reuse
  directly.
- `env.rs`: `TyEnv` maps bound names to `(SchemeId, BindingOrigin)` (`Plain`,
  `Residual(Arc<Scheme>)`, `Recursive`, or `Called(String)`), plus handled-name
  sets for diagnostics only.

## Graph unifier, builtins, tables, and diagnostics

- `unify/store.rs`: the unifier's trailed state — one ranked union-find arena
  per sort (`Rank`, `Root<D>`, `Slot<I>`, `Sort`), the grade watch table, the
  region depth, and the undo trail (`Undo`) — uniting classes by size under a
  path-compressing `find` and rolling back slot writes and `grade_watchers`
  edits atomically on `Err` (`transactional`, `probe`). `Rank` (`Weak(WeakSource)`,
  `Region(NonZeroU32)` starting at `TOP = 1`, `Generic`) couples weak status and
  its provenance in one sum type.
- `unify.rs`: CBPV, row, kind, and grade unification over `Unifier`. Failed
  equations return `Box<UnifyError>` (`UnifyResult`) carrying `TypeErrorKind`,
  `weak`, and `committed_at` from the clashing roots, and `payload`, the
  payloads' own clash beneath two producers' (`unify_producers`). Compound constructors
  unify by Hopcroft–Karp / Huet union-before-recurse; `refuse_data_free_cycle`
  (at binds) and `refuse_data_free_merge` (before two non-data constructors
  merge) enforce data-guarded recursion; one-pass Leijen `unify_row`
  (`row_spine`, `align`, `leftover`) enforces finite row spines (`RecursiveRow`)
  and scoped-label order ([[design/row-types|row types]]); `dag_height`
  (`Option<u32>`) and `MAX_UNIFY_DEPTH` (512) bound depth (`TypeTooDeep`), and
  `admit` / `admit_row` enforce the kind chain and deep data, both backed by
  untrailed generation-stamped dense per-sort scratch tables (`HeightScratch`,
  `DataScratch`); `unify_producers` and `grade_watchers` (`fire_grade_watches`)
  enforce `F^w A ⇒ A = Unit` ([[design/capture|capture]]). `SchemeId`
  distinguishes environment/generalised schemes from raw `TyId`s: `monomorphic`,
  `import_scheme` and `generalize` mint them; `instantiate` copies only
  `Rank::Generic` subgraphs, looping over curried arrow spines.
  `undecided_source_in_scheme` matches the first `Rank::Weak(source)` free node.
- `unify/graph.rs`: the representation boundary. `embed_ty` lowers a `Ty`
  (`embed_ty_with` binds some of its variables to slots; an unbound one is
  fresh), giving every occurrence its own slot even of a shared `Arc`, since a
  slot carries its occurrence's rank and witness, and looping over arrow and row
  spines under `on_graph_stack`; `import_scheme` loads a `Scheme`; `GraphBuilder`
  backs `snapshot_scheme`, `snapshot_site` (keeping witnesses) and the
  diagnostic snapshots `show_tys`/`show_comps`, which freeze several roots into
  one `Graph<[_; N]>`.
- `builtins.rs`: `Decl`, `Manifest`, `Convention::{Value(TypeRule),
  Argv}`, and one cached `(Arc<Scheme>, Spine)` per row closed by
  `Binders::close` without a live unifier. `Argv` derives `U([String] →
  Command)` from `Arm::Named(name).ty()`, and `Arm::params` embeds that type's
  parameters; `audit_record` embeds the declared report around the body's value
  type with `embed_ty_with`. Every registered boundary's declared result carries
  data-constrained type variables and deep row variables
  ([[invariants/fixed-arity|fixed arity]], [[map/core/builtins|builtins]]).
- `table.rs` and `table/`: `Table`, `Key`, `Holds`, `Vocab`, `declared(Form)`
  (`Form::{Within, Grant, Rc}`), and enum-derived vocabularies. **A table is
  total or partial (`Table.total`)**: a total table, every key present, is a
  closed record type, `Table::ty`, drawn under `Binders` (a refused key is no
  field); a partial table, every key an optional clause of its form, has no
  type and is written. `RC`, `LIMITS`, `THEME` and `MANIFEST` are total;
  `WITHIN`, `GRANT`, `EXEC` and `FS` partial. `Holds::Each(&Table)` holds a
  list of a total table, the rc's `plugins:` of `MANIFEST`.
  `Holds::At` carries a `TypeRule`, and `Vocab::row` is drawn under the same
  `Binders` (`Vocab::ty`; `Vocab::names` draws it under fresh binders for the
  bare tags), so a key's type or a row's payload may be polymorphic.
  `SETTING_BLOCK` (rc `startup`) is a setting of a block of no parameters,
  grade and result free; `SETTING_PROMPT` (rc `prompt`) is one whose block
  returns `String`. `returning` is a computation of a given result, its grade
  free. `env` is `Map String` in `WITHIN` and `RC`.
  `Key::ty` is a key's type and `Table::ty` the closed record of each
  non-refused key's, the one spelling of a table's type.
  **A clash is worded by one dispatch on its reason.** `unify_as(u, why,
  declared, found)` is `unify_ty` refined by `refine`: `Reason::Declared(t)`
  goes to `table_clash(t)`, `Reason::Each { table, .. }` to
  `table_clash(table)` only beneath two lists (otherwise the `Each` reason
  words the value as a list, offering `[]` or `[manifest]`),
  `Reason::Vocabulary(v)` to `vocab_clash(v)`, and any other reason words
  the clash itself. `unify_comp_as` is its computation form: under
  `Reason::Declared(t)`, two producers whose payloads clashed go to
  `table_clash(t)` with the payloads' clash (`UnifyError::payload`); any
  other clash is worded by the reason. `Key::why` gives the reason a key is worded by: its
  sub-table's, its element table's `Each`, or its own (`OptionField` by
  default). `table_clash` probes each key's field
  (`Unifier::record_field_at`, walking lists) in one probe and refines the
  first that fails by that key's reason, inside the probe, so the nested
  wording sees the earlier fields' equations; when none fails, the label set clashed, and
  `Reason::Declared(table)` words the value's own clash. `vocab_clash`
  (`Unifier::variant_payload_at`) refines to the innermost nested
  vocabulary whose payload clashed.
- `table/manifest.rs`: the plugin manifest, `MANIFEST`, a total table used
  only as the element type of the rc's `plugins:`: `name` (`String`, no
  blank), `handlers` (`[:]`), `hooks` (`[]`), `keybindings` (`[]`), and a
  refused `capabilities`. Its key rules quantify grades only, so one instance
  types every element of a list. `hooks` is a list of `HOOKS`, the hook-event
  vocabulary (`Vocabulary::HookEvent`), built by `hook_table` applied by
  `hook_events!` to the hook events' rows, which live host-side with
  `HookEvent`, the payloads, the results and `Guard`
  ([[map/core/shell-state|shell-state]]): each tag's payload a handler of its
  event's payload returning its event's result. `keybindings` is a list of
  one closed record `[guard, handler, key]`, its handler a function of
  `KeyPress` returning `()`.
- `error.rs`: `TypeError` (with `reason`, `weak`, `unit` and `committed:
  Option<Commitment>`), `TypeErrorKind`, `Reason`, `Standing`, `UnitCall`,
  `Unwritten`, `Collection` (`Handlers`, `Env`: a map
  key); reasons include `Collection(Collection)`,
  `Keybindings`, a list's and so not a `Collection`, and `Declared(&Table)`,
  a total table's label-set clash; kinds include `OptionsMissing` (T0081),
  `OptionsNotWritten` (T0077), `TableNotWritten` (T0079) and `ExecArgNotText`
  (retaining whether a head was handled where written). A kind that shows
  types holds a multi-root `Graph` (`TyMismatch { types: Graph<[ValIx; 2]> }`,
  `CompTyMismatch { types: Graph<[CompIx; 2]> }`, …), never a `Ty` tree.
- `explain.rs`: pure rendering of errors and hints over those graphs, through
  `ty::show`. A `committed` clash is explained by its binding
  (`commitment_note`), replacing the generic guidance; `CallsReturnedBlock`
  shows both explicit spellings. `collection_hint` is the one hint for a map
  key: a record, or any other non-map, where the map is wanted, worded by
  `Collection`'s nouns (`key`, `relation`, `entry`, `example`), else
  `Collection::element_hint`; `keybindings_hint`
  names the list spelling and a missing `guard`. `declared_hint` words a
  `Reason::Declared` clash from the table, not the unifier's orientation: a
  key the table names is needed, with its blank; a refused key earns its
  advice; any other is no key, with the nearest; a non-record is shown the
  table's spelling from its keys and blanks.

The type language, schemes, and site data live below this module in
[[map/core/ty|ty]]. Formal rules: `docs/SPEC.md` §§17.3–17.9.
