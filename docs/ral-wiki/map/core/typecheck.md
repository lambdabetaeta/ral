---
generated_at_commit: 99206dd03
generated_at_date: 2026-12-29
covers_paths: [core/src/typecheck.rs, core/src/typecheck/]
---

# Map: core / typecheck

**`core/src/typecheck/` runs single-pass Algorithm J over a ranked graph unifier (`Unifier`) and emits checked IR directly.** The algorithm is [[internals/type-inference|type-inference]], the decision [[decisions/261206_single-pass-graph-hm|single-pass-graph-hm]], the formal rules `docs/SPEC.md` §§18–19. Types and schemes live in [[map/core/ty|ty]].

- `typecheck.rs` — entry. `typecheck(phrases, SessionSchemes, Unit) -> Result<Toplevel, Vec<TypeError>>` seeds a `Generator`, runs the phrases, and only on success snapshots `Define` schemes, fills `Toplevel.admits` and fills each boundary's `SiteCell` ([[map/core/ty|ty]]). `Unit::{Script, File, Host(&'static Table), Module}` selects what is checked; `bake_prelude` checks `prelude.ral` against a `Manifest` ([[map/core/prelude|prelude]]). `SessionSchemes` carries the live bindings, the handled names (diagnostics only) and the `Manifest`.
- `generate.rs`, `generate/` — `Generator` owns the `Unifier`, `TyEnv` and the unit's pending state; `comp_in(comp, Expected)` is the one judgement, synthesising or checking.
  - `call.rs` — application (`apply_args`; `run_returned` writes the split of a call whose head returns a block), `exec_comp_ty` (a value builtin, an argv builtin or an external; a bound head is an application by then), boundary calls.
  - `data.rs` — values, records, maps, primitives, updates, indexing.
  - `control.rs` — `if`, `case`, `try` and `exits` (`try_`), `guard`, pipelines, redirects, capture, linked `use`; `if_` and `case` check `Arc<Comp>` arms directly against one target (`join`), while `check_arm` checks `Val`-arm forms.
  - `scope.rs` — `within`, `grant`, options, `audit`, `spawn`, `gather`, and the typing of a host file's tail against its `Table`.
  - `bind_rhs` picks a binding's `BindMode::{Run, Suspend, Capture}` once ([[design/capture|capture]]); `coerced` (`generate.rs`) writes a binder's coercion, capture or suspension; a `guard`'s acquisition, a producer, meets only capture.
- `env.rs` — `TyEnv`: bound names to `(SchemeId, BindingOrigin)`; a member of a recursive group in checking keeps its definition.
- `unify.rs`, `unify/` — the `Unifier`: CBPV, row, kind and grade unification; `generalize`, `instantiate`, `SchemeId`; failed equations return a boxed `UnifyError` and roll back ([[invariants/a-failed-equation-leaves-the-graph-clean|a-failed-equation-leaves-the-graph-clean]]).
  - `unify/store.rs` — ranked union-find arenas per sort (`Rank`, `ClassEntry`), the grade watch table and the undo trail; `transactional` and `probe`.
  - `unify/graph.rs` — the representation boundary: `embed_ty`, `import_scheme`, `snapshot_scheme`, `snapshot_site`, and `show_tys`/`show_comps` for diagnostics.
  - `MAX_UNIFY_DEPTH` is defined in `ty/graph.rs`; the unifier enforces it as `TypeTooDeep`.
- `builtins.rs` — `Decl`, `Manifest`, `Convention::{Value, Argv}`: builtin declarations and their closed schemes; `Manifest::get` finds any declaration, `value` one that `$name` reaches; `builtin_type_hint` shows their types.
- `table.rs`, `table/` — `Table`, `Key`, `KeyRule`, `Vocab`, and the tables `WITHIN`, `GRANT`, `RC`, `PLUGINS`: the declared shape of an option record. A total table is a closed record type, a partial one is only written ([[design/records-and-maps|records-and-maps]]). `table/grant.rs` holds `GRANT`, `EXEC`, `FS`; `table/manifest.rs` holds the plugin `MANIFEST` and `ADDS`, the vocabulary of what a plugin adds, generated from `hook_events!` (reading `fact::hook` rather than `shell` or `protocol`, [[invariants/core-is-layered|core-is-layered]]).
- `error.rs` — `TypeError`, `TypeErrorKind`, `Reason`, `ArmTarget`, `Collection`; kinds that show types hold a multi-root `Graph`, never a `Ty` tree.
- `explain.rs` — pure rendering of errors and hints from those graphs through `ty::show`: `TypeError::blame` gives the headline, the caret's label and the second label that a `Reason` makes of a clash, `decider` the place that made a parameter what it is.

A builtin that decodes declares a data result at its boundary ([[invariants/a-boundary-returns-data|a-boundary-returns-data]]); a stored scheme leaves a unit closed ([[invariants/schemes-leave-closed|schemes-leave-closed]]).
