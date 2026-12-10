---
generated_at_commit: 4b1619ac
generated_at_date: 2026-12-09
covers_paths: [core/src/ty.rs, core/src/ty/]
---

# Map: core / ty

`core/src/ty.rs` and `core/src/ty/` are the type language as data, below the
[[map/core/ir|IR]] and the [[map/core/typecheck|checker]]: the IR's schemes and
sites name it, and nothing in it reads a unifier or a runtime value.

Finite declaration types (`Ty`, `Row`, `CompTy`) wrap `Arc<TyNode>`,
`Arc<RowNode>`, and `Arc<CompTyNode>`; builtins declare their schemes in them.
**Everything that leaves a unifier — a stored scheme, a boundary site, the
types a diagnostic shows — is one checked `Graph`**, so cycles are direct
back-edges, free nodes carry inline metadata, and open schemes are
unrepresentable ([[invariants/schemes-leave-closed|schemes leave closed]]).

- `ty.rs`: `Ty`, `CompTy`, `Grade`, `Row`, `Label`, the variable newtypes
  (`TyVar`, `RowVar`, `CompTyVar`, `GradeVar`, `Var`), and `TAG_PREFIX`, the
  sigil of a tag, written once.
- `ty/kind.rs`: `Kind`, the chain `number ⊂ comparable ⊂ scalar ⊂ data ⊂ any`,
  and `Head`. Its meet is `min`; each head has a least kind, and a kind admits
  the heads whose least kind lies at or below it.
- `ty/site.rs`: the node language. `ValShape` and `CompShape` live in two
  arrays indexed by `ValIx` and `CompIx`, so `Thunk` can only name a
  computation and `List` only a value; `Ix` is either. `Nodes` holds checked
  arrays; `Graph<R = ValIx>` enters them at `R: Roots` — one value for a
  scheme or site, `[ValIx; N]` or `[CompIx; N]` for a diagnostic. `RawGraph`
  is the wire form, and `Graph::new` the only constructor: it refuses an index
  out of bounds (`DanglingNode`), a variable described twice
  (`VariableConflict`), or a cycle through no data (`UnguardedCycle`). Height
  is not bounded: a type may stack several of the unifier's bounded bindings.
  Past it, walkers index unchecked, loop over arrow and row spines, and
  recurse along height under `on_graph_stack`. Free value/computation nodes and open row tails carry inline
  `kind`, `deep`, and `weak`; `GradeShape::Free` carries no `weak`, because a
  free grade is always quantified ([[internals/type-inference|why]]).
  `Site { graph, unit }` tags a graph with a `UnitId` — an OS nonce drawn once
  per process and a sequence counter — and `Site::new` checks a `RawSite`.
  `Site::placeholder` allocates a distinct `Arc<Site>` over one shared
  empty-variant `Graph` (with zero `UnitId`) that sealing always replaces.
  `Fixings` is the session's table of what each unit's weak
  `comparable` variables were fixed to, keyed by `(UnitId, var)`, which a
  session's threads share and a new session snapshots
  ([[map/core/shell-state|shell-state]]). Runtime admission walks a `Site`
  against `Fixings` in `shell/runtime/admit.rs`.
- `ty/scheme.rs`: `Scheme = Graph` (`spine`, `arity`, `weak`, `has_weak`,
  `delays_weak`, `quantified`, `boundary_result_is_data`), shared as
  `Arc<Scheme>`. `Binders::close` lowers a builtin's finite `Ty` under its own
  binder supply into a `Scheme` without a live unifier, one node per
  occurrence: only a binder is shared, as in embedding, so each occurrence
  instantiates to its own slot, which carries its use's rank and witness.
  Lowering costs time and space proportional to the `Ty` unfolded as a tree,
  so `close` is for hand-written declarations. The child reader checks
  environment and recursively linked-module schemes with `Scheme::new`
  ([[map/core/transport|transport]]). Equality is structural.
- `ty/exec_arg.rs`: `RefusedArg`, the shapes `execve(2)` has no argument for, one
  match on a `Head`.
- `ty/typed.rs`: `Typed`, a `Datum` whose encoding has a ral type derived from
  its own fields, and the record and variant types ral shows for a Rust type
  ([[map/core/transport|transport]]).
- `ty/fmt.rs`: the one renderer, over `Nodes`. `show(nodes, roots)` prints a
  diagnostic's types side by side, so a variable they share has one name;
  `Display for Scheme` adds the `∀` prefix. A scan finds cycle headers
  (`μ`-binders, bracketed as an arrow's domain) and mints names in order of
  appearance from one alphabet per sort (`α…`, `ϕ…`, `ρ…`, `ν…`). Producers
  print as `Command`, `Returns A`, or `Command[ν] A`, hiding a free grade
  whose payload excludes `Unit`; a scheme quantifies only the grades it
  prints, and names weak variables `_α` after its binders.

`Str`, the shared immutable string a `Value::String` holds, lives in
`core/src/data/string.rs`, exported as `data::Str`.
