---
generated_at_commit: 25924ab9
generated_at_date: 2026-12-06
covers_paths: [core/src/ty.rs, core/src/ty/]
---

# Map: core / ty

`core/src/ty.rs` and `core/src/ty/` are the type language as data, below the
[[map/core/ir|IR]] and the [[map/core/typecheck|checker]]: the IR's schemes and
sites name it, and nothing in it reads a unifier or a runtime value.

Finite diagnostic and declaration types (`Ty`, `Row`, `CompTy`) wrap
`Arc<TyNode>`, `Arc<RowNode>`, and `Arc<CompTyNode>` directly. **Persistent
schemes and boundary sites share one flat node-graph representation
(`Arc<[Node]>` + `root: Id`)** so cycles are direct `Id` back-edges, free nodes
carry inline metadata, and open schemes are unrepresentable.

- `ty.rs`: `Ty`, `CompTy`, `Grade`, `Row`, `Label`, `Head`, `Producer`, the
  variable newtypes (`TyVar`, `RowVar`, `CompTyVar`, `GradeVar`, `Var`), and
  `TAG_PREFIX`, the sigil of a tag, written once.
- `ty/kind.rs`: `Kind`, the chain `number ⊂ comparable ⊂ scalar ⊂ data ⊂ any`.
  Its meet is `min`; `Head::least` gives each head its least kind, and a kind
  admits the heads whose least kind lies at or below it.
- `ty/site.rs`: `Node`, `Shape`, `GradeShape`, `Fields`, `Tail`, and
  `check_graph`, which certifies that every node reference lies within `nodes`
  (`DecodeCause::DanglingNode`). Free type/computation nodes and open row tails
  carry inline `kind`, `deep`, and `weak` (`rank == 0`) metadata; free grades
  carry `GradeShape::Free`. `Site { nodes, root, unit }` tags a flat node graph
  with a `UnitId` — an OS nonce drawn once per process and a sequence counter
  (`Site::placeholder` mints a distinct empty `Arc<Site>` placeholder sealed by
  `SiteSealer` at unit end). `Fixings` is the session's table of what each
  unit's weak `comparable` variables were fixed to, keyed by `(UnitId, var)`,
  which a session's threads share and a new session snapshots
  ([[map/core/shell-state|shell-state]]). Runtime admission walks a `Site`
  against `Fixings` in `shell/runtime/admit.rs`.
- `ty/scheme.rs`: `Scheme { nodes: Arc<[Node]>, root: Id }` (`arity`, `weak`,
  `has_weak`, `delays_weak`). `Closed(Arc<Scheme>)` validates via `check_graph`
  (`Closed::new`, `Closed::from_checked`), constructed by
  `Unifier::snapshot_closed`, `Binders::close` (a builtin's own binder supply
  lowering a finite `Ty` into a `Scheme` without a live unifier), or checked
  deserialisation. The child reader validates environment and recursively
  linked-module schemes with `Closed::new`, refusing bad node indices with
  `DecodeCause::DanglingNode` at their JSON path
  ([[map/core/transport|transport]],
  [[invariants/schemes-leave-closed|schemes leave closed]]). Equality is
  structural.
- `ty/exec_arg.rs`: `RefusedArg`, the shapes `execve(2)` has no argument for, one
  match on a `Head`.
- `ty/typed.rs`: `Typed`, a `Datum` whose encoding has a ral type derived from
  its own fields, and the record and variant types ral shows for a Rust type
  ([[map/core/transport|transport]]).
- `ty/fmt.rs`: `Display` for finite `Ty`/`CompTy`/`Row`/`Label` (with `FmtCtx`
  for shared diagnostic variable names) and `Display for Scheme` directly over
  `Scheme { nodes, root }`. Scheme formatting discovers cycle headers by DFS
  (emitting `μ`-binders), assigns canonical Greek letters, prints producers as
  `Command`, `Returns A`, or `Command[ν] A` (hiding free grades whose paired
  type excludes `Unit`), and quantifies only visible grades.

`Str`, the shared immutable string a `Value::String` holds, lives in
`core/src/data/string.rs`, exported as `data::Str`.
