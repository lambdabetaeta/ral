---
generated_at_commit: 680e4796e625b408ca4fc68ab140f4b08b282bfb
generated_at_date: 2026-12-24
covers_paths: [core/src/ty.rs, core/src/ty/]
---

# Map: core / ty

**`core/src/ty.rs` and `core/src/ty/` are the type language as data, below the [[map/core/ir|IR]] and the [[map/core/typecheck|checker]]: finite declaration types, and the one checked `Graph` everything leaving a unifier is.** The IR's schemes and sites name this layer; nothing in it reads a unifier or a runtime value.

Finite declaration types (`Ty`, `Row`, `CompTy`) are handles over `TyNode`, `RowNode` and `CompTyNode`; builtins declare their schemes in them. A stored scheme, a boundary site and the types a diagnostic shows are each a `Graph` ([[invariants/schemes-leave-closed|schemes-leave-closed]]).

- `ty.rs` — `Ty`, `CompTy`, `Grade`, `Row`, `Label`, the variable newtypes (`TyVar`, `RowVar`, `CompTyVar`, `GradeVar`, `Var`), and `TAG_PREFIX`, the sigil of a tag, written once.
- `ty/kind.rs` — `Kind`, the chain `number ⊂ comparable ⊂ scalar ⊂ nonunit ⊂ data ⊂ any`, and `Head`; each head has a least kind, and `Kind::admits` says which heads a kind holds ([[decisions/260930_operators-are-kinded|operators-are-kinded]]).
- `ty/site.rs` — the node language: `ValShape` and `CompShape` in two arrays indexed by `ValIx` and `CompIx`, held by `Nodes`; `Graph<R = ValIx>` is a type of it, which `Graph::new` checks as it is made and `Graph::check` once it is decoded; `RawGraph` is its spelling. `Site { graph, unit }` tags a graph with a `UnitId`; `SiteCell` is the site at a boundary call, empty until the checker has solved its unit. `Fixings` records what each unit's weak `comparable` variables were fixed to, shared by a session's threads. `MAX_UNIFY_DEPTH` (512) bounds the structure a unifier binds a variable to; walkers recurse along a graph's height under `on_graph_stack`.
- `ty/scheme.rs` — `Scheme = Graph`, shared as `Arc<Scheme>`, with `spine`, `weak`, `has_weak`, `delays_weak`, `quantified` and `boundary_result_is_data`; `Binders::close` turns a builtin's declared `Ty` into a `Scheme` without a live unifier.
- `ty/exec_arg.rs` — `RefusedArg` (`strum::{IntoStaticStr, VariantArray}`, `kebab-case`, labelled directly in `fact/error/invalid.rs`), the shapes `execve(2)` has no argument for, one wildcard-free match on a `Head` read by both the checker and the spawn ([[invariants/exec-argv-is-words|exec-argv-is-words]]).
- `ty/typed.rs` — `Typed`, a `Datum` with a ral type; includes the leaf implementations, such as `UnsignedInt<u64>` and `UnsignedInt<usize>` ([[map/core/transport|transport]]).
- `ty/fmt.rs` — the one renderer, over `Nodes`: `show(nodes, roots)` prints several roots with shared variables named once; `Display for Scheme` adds the `∀` prefix.

`Str`, the shared immutable string, is `data::Str` in `core/src/data/string.rs`. Runtime admission walks a `Site` against `Fixings` in `shell/runtime/admit.rs` ([[map/core/shell-state|shell-state]]). Inference over these types is [[internals/type-inference|type-inference]].
