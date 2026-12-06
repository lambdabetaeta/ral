---
generated_at_commit: 25924ab9
generated_at_date: 2026-12-06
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
  `Define` schemes (`snapshot_closed`), snapshot `residual_uses` into
  `Toplevel.admits` (`snapshot_site`), and — when `pending_sites` is non-empty —
  run `SiteSealer` over the phrases to seal every `Site::placeholder()`
  allocation. No checked tree escapes a refused unit. Re-checking a checked tree
  accepts it and inserts no further elaboration; raw node ids are not canonical,
  so the two trees need not be `==`.
- `SiteSealer` walks checked phrases only when `pending_sites` is non-empty,
  replacing each `Site::placeholder()` matched by `Arc::ptr_eq` with
  `Arc::new(u.snapshot_site(..))` and memoising `GroupNode`s by `Arc` identity.
- `SessionSchemes` carries bindings, `handled: Vec<String>` for diagnostics
  only, and the host's `Manifest`. `Generator::seeded` imports every binding
  via `Unifier::import_closed`; scheme-less captured block locals during hook
  or handler closure re-inference receive one rank-zero monomorphic node
  (`WeakSource::Host`), so `bindings` remains `Vec<(String, Option<Closed>)>`.
- `bake_prelude` checks against the manifest and returns the annotated prelude,
  whose definitions carry their `Closed` schemes; there is no separate scheme
  blob.
- `arm_stands_in(name, comp, schemes)` checks a persistent handler against
  `U([String] → Command)` in a region and calls `finish`, returning only an
  install verdict (`within` needs no runtime vet). `binding_value_scheme`
  checks a hook body in a region, generalises its thunk at rank zero, calls
  `finish`, and exports `snapshot_closed` on success. `takes` tests whether a
  `Closed` block scheme unifies with an `n`-argument producer.

## Single-pass inference

`generate.rs` and `generate/` build checked `Comp` and `Val` directly alongside
their `CompId`/`TyId` nodes in `Unifier`.

- `generate.rs`: `Generator` owns `Unifier`, `errors`, `gates`, `unit_reads`,
  `pending_sites`, `env: TyEnv`, `rec_groups`, `residual_uses`, and
  `synth_counter`. `bind_rhs` inspects `CompHead` immediately at `let` (and
  `guard` acquisition): `Fun` boxes as `U C`, `Return(Output, _)` selects
  `captured_string` and binds `String`, `Return(Value, A)` binds `A`,
  `Return(Free(g), A)` fixes `g := Value` and binds `A`, and `Free` unifies
  with `F^p α`. `let_` runs inside `region`, wraps a command RHS in
  `captured_string`, runs `collect_pattern`, exits the region, and generalises
  each binder via `u.generalize(ty)`. `rec_group` checks a group once in its
  own region and caches `(Box<[SchemeId]>, Arc<GroupNode>)` by source `Arc`
  identity; every projection instantiates its member's `SchemeId`.
  `note_residual_use` refuses a stored name once per unit if its `Closed`
  scheme's `delays_weak` reaches a weak node beneath a thunk or handle;
  accepted data residuals enter `residual_uses` for `Toplevel.admits`
  ([[invariants/schemes-leave-closed|scheme invariants]]). `finish` checks
  deferred argv `gates`, attaches `unit_reads` notes on error, and sorts errors
  stably by span.
- `generate/call.rs`: plain CBPV `C-App` (`apply_args` chains `head ≐ param_ty
  → res` left-to-right with `Reason::Call { recursive_call }`, checking
  non-block arguments before literal `Val::Thunk` blocks via `argument_order`
  and restoring source order). `head_class` follows binding → value builtin →
  base frame → external, consulting Σ and lexical bindings alone. A bound head
  emits `Exec` directly (refusing spread with `SpreadHead::Applied`); a
  base-frame call has result `Command`; boundary `Exec`s stamp
  `Some(self.pending_site(ty))` (allocating a `Site::placeholder()` and
  recording `(Arc<Site>, TyId)` in `pending_sites`). `argv`
  queues single-element gates; `arm`, `stands_in`, and `install_arm` enforce
  `U([String] → Command)` (or catch-all `U(String → [String] → Command)`).
- `generate/data.rs`: values, records, maps, primitives, updates, and indexing.
  `Key::{Label, Position, Data}` immediately requires a record slot, list, or
  string-keyed map; duplicate static keys are diagnosed (`DuplicateField`)
  ([[decisions/261102_a-written-key-is-a-name|a written key is a name]]).
- `generate/control.rs`: joins, `if`, `case`, `try`, `guard`, pipelines,
  redirects, capture, and linked `Use`. `Use` imports and instantiates every
  public scheme in the module's checked `Toplevel`, returning `F` of their
  closed record. Arms check against fresh results, then equate with the join.
  `Generator::guard` runs `acquire` through `scope_body` and `bind_rhs`
  (wrapping a command acquisition as `{ captured_string(Force(acquire)) }`),
  checks body against `resource`, and checks release against `resource` plus
  `ExitCase::<ErrorRecord>::ty()`. Pipelines demand ready-producer shape,
  require non-final stages to write, and refuse decoders mid-pipeline; stdout
  redirects retain payload at a fresh grade.
- `generate/scope.rs`: `within`, `grant`, options, audit, spawn, and gather.
  `file_options` follows elaborated binds and sequences to a written tail; only
  a manifest admits a written one-parameter factory, one level deep.
  `check_options` checks keys with `check_option` inline (`Holds::Table`
  recurses on record literals; `Holds::At` uses `equate_held`; `Holds::Handlers`
  checks a written map via `install_arm` in its own region and any other value
  against `Map(U([String] → Command))`; `Holds::CatchAll` uses the catch-all
  arm rule; rc `prompt`/`startup` and manifest `hooks`/`keybindings` stay
  `Holds::Decoded`).
- `env.rs`: `TyEnv` maps bound names to `(SchemeId, Option<Closed>)` (keeping
  `Some(closed)` for imported session bindings with `has_weak()`), plus
  handled-name sets for diagnostics only.

## Graph unifier, builtins, tables, and diagnostics

- `unify.rs`: `Unifier` is a single-arena first-order union-find (`Vec<Slot>`)
  covering `TyId`, `CompId`, `RowId`, and `GradeId`. Every `Root` carries a
  `rank` (`0` = weak/unit, `1..` = region depth, `GENERIC = u32::MAX`), optional
  `WeakSource`, optional witness `Span`, and `Desc`. An `Undo` trail rolls back
  slot writes and `grade_watchers` edits atomically on `Err` in `unify_ty`,
  `unify_comp`, and `unify_row`. Compound constructors unify by Hopcroft–Karp /
  Huet union-before-recurse, terminating all data-guarded equi-recursive cycles
  in `O(α(n))`. `refuse_data_free_cycle` enforces data-guarded recursion;
  one-pass Leijen `unify_row` (`row_spine`, `align`, `leftover`) enforces
  finite row spines (`RecursiveRow`) and scoped-label order
  ([[design/row-types|row types]]); `dag_height` and `MAX_UNIFY_DEPTH` (512)
  bound depth (`TypeTooDeep`); `admit` / `admit_row` enforce the kind chain and
  deep data; `unify_producers` and `grade_watchers` (`fire_grade_watches`)
  enforce `F^w A ⇒ A = Unit` ([[design/capture|capture]]). `SchemeId`
  distinguishes environment/generalised schemes from raw `TyId`s: `monomorphic`,
  `import_closed` (rank `0` for `weak`, `GENERIC` for quantified), and
  `generalize` (marking `rank > current_rank` nodes `GENERIC`) mint `SchemeId`s;
  `instantiate` copies only `GENERIC` subgraphs while sharing
  `rank <= current_rank` nodes; `undecided_source_in_scheme` checks weak
  reachability; `GraphBuilder` backs `snapshot_scheme`, `snapshot_closed` (on
  `SchemeId`), and `snapshot_site` (on `TyId`, preserving witnesses on sites);
  `quote_*` renders finite `Ty`/`CompTy`/`Row` for diagnostics.
- `builtins.rs`: `Decl`, `Manifest`, `Convention::{Value(BuiltinTypeRule), Argv}`,
  and cached `Closed` schemes/curry spines closed by `Binders::close` without a
  live unifier. `Argv` derives `U([String] → Command)` from `Arm::Named(name).ty()`.
  Every registered boundary's declared result carries data-constrained type
  variables and deep row variables
  ([[invariants/fixed-arity|fixed arity]], [[map/core/builtins|builtins]]).
- `table.rs` and `table/`: `Table`, `Key`, `Holds`, `Vocab`, `declared(Form)`,
  and enum-derived vocabularies (`RC`, `LIMITS`, `THEME`, `MANIFEST`, `GRANT`).
  `unify_held` and `unify_vocab` check field equations inline against `&mut
  Unifier`; no declared table becomes a unified record type.
- `error.rs`: `TypeError`, `TypeErrorKind`, `Reason`, `Standing`, `UnitCall`,
  `Unwritten`, `OptionsContext`, `OptionsMissing` (T0081), `OptionsNotWritten`
  (T0077), `TableNotWritten` (T0079), `ExecArgNotText` (retaining whether a
  head was handled where written). `Reason::Binding` is a unit variant;
  `Reason::Call { recursive_call: bool }` tracks recursive calls.
- `explain.rs`: pure rendering of errors and hints, attaching `unit_reads`
  notes from final resolved heads at `finish`.

The type language, schemes, and site data live below this module in
[[map/core/ty|ty]]. Formal rules: `docs/SPEC.md` §§17.3–17.9.
