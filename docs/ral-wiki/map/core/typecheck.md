---
generated_at_commit: 933726fc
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
  the unit's purpose: `Host` checks its tail as written options inline (SPEC
  §15.3); `Module` runs `undecided_exports` after `finish`, refusing any public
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
  redirects, capture, and linked `Use`. `join_target` takes the expected type
  or a fresh one; `join_arms` checks each `JoinArm` against it via
  `check_arm`/`check_block` as soon as the arm is reached. `Use` imports and
  instantiates every public scheme in the module's checked `Toplevel`, returning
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
  `file_options` follows elaborated binds and sequences to a written tail; only
  a manifest admits a written one-parameter factory, one level deep.
  `check_options` checks keys in source-span order with `check_option` inline
  (`Holds::Table` recurses on record literals; `Holds::At` instantiates its
  rule through `Generator::declared` and uses `equate_held`;
  `Holds::Handlers` checks a written map in source-span order via `arm` and any
  other value against `Map(U([String] → Command))`; `Holds::CatchAll` uses `arm`
  with `Arm::CatchAll`; only rc `plugins` is `Holds::Decoded`).
  `Generator::declared` closes a `TypeRule` with `Binders::close`, imports and
  instantiates it, as a builtin's scheme is: the one place a declared type
  enters the unifier. `body_block` checks scope bodies against an upfront
  ready producer (`F^g α`), which `audit` and `spawn` reuse directly.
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
  `weak`, and `committed_at` from the clashing roots. Compound constructors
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
- `table.rs` and `table/`: `Table`, `Key`, `Holds`, `Vocab`, `declared(Form)`,
  and enum-derived vocabularies (`WITHIN`, `RC`, `LIMITS`, `THEME`, `GRANT`).
  `Holds::At` carries a `TypeRule`, and `Vocab::row` is drawn under the same
  `Binders` (`Vocab::ty`; `Vocab::names` draws it under fresh binders for the
  bare tags), so a key's type or a row's payload may be polymorphic.
  `SETTING_BLOCK` is `Setting(Block)`, a block of no parameters with grade and
  result free, for rc `prompt` and `startup`; `env` is `Map String` in `WITHIN`
  and `RC`. `unify_held` equates a field with its declared type once, refining a failed
  vocabulary equation through `vocab_clash` (`Unifier::variant_payload_at` and
  `probe`) to the innermost nested vocabulary whose payload clashed; no declared
  table becomes a unified record type.
- `table/manifest.rs`: the plugin manifest's table, `MANIFEST`, and every type
  it names. One `hook_events!` row per event spells its variant, payload and
  label, and the macro emits both `HookEvent` and the `HOOKS` table, each
  event's handler a function of its payload. The payloads are `Typed`
  records — `BufferChange`, `CommandAt`, `PreExec`, `PostExec`, `Chpwd`,
  `KeyPress`; `prompt`'s is the `String` — and `Guard` (`` `always `` or
  `` `when regex ``) is a `Typed` variant. `keybindings` is a list of one
  closed record `[guard, handler, key]`. `shell::runtime` re-exports them for
  the host, whose dispatchers encode the payloads
  ([[map/repl/plugins|plugins]]).
- `error.rs`: `TypeError` (with `reason`, `weak`, `unit` and `committed:
  Option<Commitment>`), `TypeErrorKind`, `Reason`, `Standing`, `UnitCall`,
  `Unwritten`, `OptionsContext`, `Collection` (`Handlers`, `Env`: a map key,
  whose nouns word its hint); reasons include `Collection(Collection)` and
  `Keybindings`, a list's and so not a `Collection`; kinds include `OptionsMissing` (T0081),
  `OptionsNotWritten` (T0077), `TableNotWritten` (T0079) and `ExecArgNotText`
  (retaining whether a head was handled where written). A kind that shows
  types holds a multi-root `Graph` (`TyMismatch { types: Graph<[ValIx; 2]> }`,
  `CompTyMismatch { types: Graph<[CompIx; 2]> }`, …), never a `Ty` tree.
- `explain.rs`: pure rendering of errors and hints over those graphs, through
  `ty::show`. A `committed` clash is explained by its binding
  (`commitment_note`), replacing the generic guidance; `CallsReturnedBlock`
  shows both explicit spellings. `collection_hint` is the one hint for a map
  key: a record, or any other non-map, where the map is wanted, worded by
  the `Collection`'s nouns, else `Collection::element_hint`; `keybindings_hint`
  names the list spelling and a missing `guard`.

The type language, schemes, and site data live below this module in
[[map/core/ty|ty]]. Formal rules: `docs/SPEC.md` §§17.3–17.9.
