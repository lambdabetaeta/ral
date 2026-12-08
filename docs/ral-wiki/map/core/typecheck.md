---
generated_at_commit: 9e1ab4f5
generated_at_date: 2026-12-08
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
  definition reaching a free rank-zero node (`UndecidedExport { name, scheme,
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
  re-inference receive one rank-zero monomorphic node (`WeakSource::Host`).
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
  `finish` asserts `rank == TOP`, checks deferred argv `gates`, attaches
  `unit_reads` notes on error, and sorts errors stably by span.
- `generate/call.rs`: plain CBPV `C-App` (`apply_args` chains `head ≐ param_ty
  → res` left-to-right under `Reason::Call`, `Reason::LetRecSelf` for a
  recursive call, or `Reason::CallsReturnedBlock` when the head returns a
  block, checking non-block arguments before literal `Val::Thunk` blocks via
  `argument_order` and restoring source order). `head_class` follows binding →
  value builtin → base frame → external, consulting Σ (`self.builtins`) and
  lexical bindings alone. A bound head emits `Exec` directly (refusing spread
  with `SpreadHead::Applied`); a base-frame call has result `Command`; boundary
  `Exec`s stamp `boundary_site`, partial ones under one η-expansion. `argv`
  queues single-element gates; `arm` delegates to `check_arm` against `Command`
  for `U([String] → Command)` and catch-all `U(String → [String] → Command)`.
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
  require non-final stages to write, and refuse decoders mid-pipeline; stdout
  redirects retain payload at a fresh grade; `redirect_operands` holds each
  operand to kind `scalar` (`Reason::RedirectOperand`).
- `generate/scope.rs`: `within`, `grant`, options, audit, spawn, and gather.
  `file_options` follows elaborated binds and sequences to a written tail; only
  a manifest admits a written one-parameter factory, one level deep.
  `check_options` checks keys in source-span order with `check_option` inline
  (`Holds::Table` recurses on record literals; `Holds::At` uses `equate_held`;
  `Holds::Handlers` checks a written map in source-span order via `arm` and any
  other value against `Map(U([String] → Command))`; `Holds::CatchAll` uses `arm`
  with `Arm::CatchAll`; rc `prompt`/`startup` and manifest `hooks`/`keybindings`
  stay `Holds::Decoded`). `body_block` checks scope bodies against an upfront
  ready producer (`F^g α`), which `audit` and `spawn` reuse directly.
- `env.rs`: `TyEnv` maps bound names to `(SchemeId, BindingOrigin)` (`Plain`,
  `Residual(Arc<Scheme>)`, `Recursive`, or `Called(String)`), plus handled-name
  sets for diagnostics only.

## Graph unifier, builtins, tables, and diagnostics

- `unify.rs`: `Unifier` is a single-arena first-order union-find (`Vec<Slot>`)
  covering `TyId`, `CompId`, `RowId`, and `GradeId`, united by size under a
  path-compressing `find`. Every `Root` carries a `rank` (`WEAK = 0` for weak,
  `TOP = 1` at the unit top level, `2..` for region depths, `GENERIC =
  u32::MAX`), `size`, `provenance: Option<WeakSource>` (messages only), one
  `witness` span (what narrowed its kind while free, what fixed it once fixed),
  and `Desc`. Failed equations return `Box<UnifyError>` (`UnifyResult`) carrying
  `TypeErrorKind`, `weak`, and `committed_at` from the clashing roots. An `Undo`
  trail rolls back slot writes and `grade_watchers` edits atomically on `Err` in
  `unify_ty`, `unify_comp`, and `unify_row`. Compound constructors unify by
  Hopcroft–Karp / Huet union-before-recurse; `refuse_data_free_cycle` (at binds)
  and `refuse_data_free_merge` (before two non-data constructors merge) enforce
  data-guarded recursion; one-pass Leijen `unify_row` (`row_spine`, `align`,
  `leftover`) enforces finite row spines (`RecursiveRow`) and scoped-label order
  ([[design/row-types|row types]]); `dag_height` (`Option<u32>`, memoising spine
  tails too) and `MAX_UNIFY_DEPTH` (512) bound depth (`TypeTooDeep`); `admit` /
  `admit_row` enforce the kind chain and deep data; `unify_producers` and
  `grade_watchers` (`fire_grade_watches`) enforce `F^w A ⇒ A = Unit`
  ([[design/capture|capture]]). `SchemeId` distinguishes
  environment/generalised schemes from raw `TyId`s: `monomorphic`,
  `import_scheme` and `generalize` mint them; `instantiate` copies only
  `GENERIC` subgraphs, looping over curried arrow spines.
  `undecided_source_in_scheme` returns the `WeakSource` of the first rank-zero
  free node.
- `unify/graph.rs`: the representation boundary. `embed_*` lower finite
  `Ty`/`CompTy` (memoising shared `Arc` DAG pointers and looping over arrow and
  row spines under `on_graph_stack`); `import_scheme` loads a `Scheme`;
  `GraphBuilder` backs `snapshot_scheme`, `snapshot_site` (keeping witnesses)
  and the diagnostic snapshots `show_tys`/`show_comps`, which freeze several
  roots into one `Graph<[_; N]>`.
- `builtins.rs`: `Decl`, `Manifest`, `Convention::{Value(BuiltinTypeRule),
  Argv}`, and one cached `(Arc<Scheme>, Spine)` per row closed by
  `Binders::close` without a live unifier (`Decl::warmed` shares the row's
  warmed cache across clones). `Argv` derives `U([String] → Command)` from
  `Arm::Named(name).ty()`; `audit_record` builds the outcome record directly in
  `Unifier`. Every registered boundary's declared result carries
  data-constrained type variables and deep row variables
  ([[invariants/fixed-arity|fixed arity]], [[map/core/builtins|builtins]]).
- `table.rs` and `table/`: `Table`, `Key`, `Holds`, `Vocab`, `declared(Form)`,
  and enum-derived vocabularies (`RC`, `LIMITS`, `THEME`, `MANIFEST`, `GRANT`).
  `unify_held` and `unify_vocab` check field equations inline against `&mut
  Unifier`; no declared table becomes a unified record type.
- `error.rs`: `TypeError` (with `reason`, `weak`, `unit` and `committed:
  Option<Commitment>`), `TypeErrorKind`, `Reason`, `Standing`, `UnitCall`,
  `Unwritten`, `OptionsContext`; kinds include `OptionsMissing` (T0081),
  `OptionsNotWritten` (T0077), `TableNotWritten` (T0079) and `ExecArgNotText`
  (retaining whether a head was handled where written). A kind that shows
  types holds a multi-root `Graph` (`TyMismatch { types: Graph<[ValIx; 2]> }`,
  `CompTyMismatch { types: Graph<[CompIx; 2]> }`, …), never a `Ty` tree.
- `explain.rs`: pure rendering of errors and hints over those graphs, through
  `ty::show`. A `committed` clash is explained by its binding
  (`commitment_note`), replacing the generic guidance; `CallsReturnedBlock`
  shows both explicit spellings.

The type language, schemes, and site data live below this module in
[[map/core/ty|ty]]. Formal rules: `docs/SPEC.md` §§17.3–17.9.
