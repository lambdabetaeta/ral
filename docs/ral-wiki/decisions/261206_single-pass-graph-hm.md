---
status: active
generated_at_commit: 25924ab9
verified_at_commit: 25924ab9
verified_at_date: 2026-12-06
anchors: [Unifier, Generator, SchemeId, check_graph, Scheme, Closed, Site, typecheck]
---

# Single-pass Algorithm J over a ranked graph unifier

**Type inference is one syntax-directed pass over a first-order union-find type
graph, with plain CBPV application and eager binding-mode selection.**
The previous three-phase architecture (pending `Inferring` IR, suspended
`bound`/`apply` matches in `Solver`, and `Readback`) plus hash-consed term
handles (`intern.rs`), co-inductive obligation tables (`Pairs` and one-sided
structural keys), and separate μ-equation tables (`Role::Mu`) paid high
structural complexity for two features — returned-thunk call splitting and
deferred binding-mode order-independence — that do not pay for the extra IR
phase, holes, and dual representations they demanded.

This decision supersedes
[[decisions/261110_elaboration-is-decided-by-suspended-matches|elaboration is decided by suspended matches]]
and
[[decisions/260606_unify-one-sided-obligations|one-sided obligations]].

## Decision

### 1. First-order graph union-find and shared flat type graphs

**Every type node in `Unifier` — both variables and constructors across value
types, computation types, rows, and grades — is a ranked slot in one union-find
arena.**

- **Ranks govern sharing and generalisation.** Rank `0` is weak/unit-level,
  `1..` is region depth, and `GENERIC` (`u32::MAX`) marks generalised subgraphs.
  Unification keeps the lower rank and lowers reachable nodes; an atomic undo
  trail rolls back slot mutations and grade watchers on `Err`.
- **Hopcroft–Karp / Huet union-before-recurse terminates all data-guarded
  cycles in `O(α(n))`.** Compound constructors (`List`, `Map`, `Handle`,
  `Thunk`, `Return`, `Fun`, and `Record`/`Variant` wrappers before `unify_row`)
  union their roots before recursing on children. Because both value-anchored
  and computation-anchored representations of the same regular tree unify
  directly by root merging, the co-inductive `Pairs` table, one-sided
  structural keys, and global hash-consing table (`intern.rs`) are retired.
  Data-guarded recursion (`refuse_data_free_cycle`), finite row spines
  (one-pass Leijen `unify_row`), kind narrowing, and `grade_watchers` for
  `F^w A ⇒ A = Unit` remain enforced on the graph directly.
- **`Scheme` (`Closed`) and `Site` share one flat node-graph representation
  (`Arc<[Node]>` + `root: Id`).** Free nodes carry inline `kind`, `deep`, and
  `weak` (`rank == 0`) metadata, and cycles are direct `Id` back-edges rather
  than separate `Role::Mu` tables. Open schemes are unrepresentable:
  `Closed::new` validates every node index via `check_graph` (`DanglingNode`),
  retiring `OpenScheme`.
- **Generalisation and instantiation operate directly on the graph, typed by
  `SchemeId`.** `generalize`, `monomorphic`, and `import_closed` mint `SchemeId`
  handles; `generalize` marks reachable nodes with `rank > current_rank` as
  `GENERIC`, and `instantiate` copies only the `GENERIC` subgraph at the current
  rank (registering fresh grade watchers) while sharing `rank <= current_rank`
  nodes directly. `import_closed` allocates `weak` nodes at rank `0` and
  quantified nodes at `GENERIC`, retiring `settle_weak`, `reseed_weak`,
  `subst.rs`, and `generalize.rs`.

### 2. Plain CBPV `C-App` (no returned-thunk call splitting)

**Application `M v₁ … vₙ` always equates `M` directly with `A₁ → … → Aₙ → C`.**

- A computation returning a block (`F^p (U (A → C))`) is never forced
  implicitly at a call site. Callers bind or force the returned block
  explicitly (`let h = make 1; h 2` or `!{make 1} 2`).
- Non-block arguments are still checked before literal `{ … }` block arguments
  so sibling arguments guide block parameter types, while the arrow chain
  itself stays left-to-right.
- Retiring implicit splitting deletes `CallHole`, `CompKind::BindingCall`,
  `ConflictingDefaults` (`T0080`), and `defaulted_at` provenance.

### 3. Single-pass Algorithm J

**`Generator` owns `Unifier` directly and constructs checked `Comp` in one
pass.**

- **One IR phase.** The `Phase` trait, `Serial`, `Explicit`, `Inferring`,
  `BindHole`, `Solver`, `Solution`, and `Readback` are retired. IR types are
  parameterised only by `<D: IrData = RuntimeData>` (plus `Phrase`'s scheme
  parameter `S`).
- **Eager binding-mode selection (`bind_rhs`).** At exit of a `let` right-hand
  side (and `guard`'s acquisition), `bind_rhs` inspects the resolved computation
  head (`CompHead`) immediately:
  - `Fun(..)` boxes the residual lambda (`U C`, run);
  - `Return(Output, Unit)` wraps the RHS immediately in `Capture + Decode`
    (`captured_string`) and binds `String`;
  - `Return(Value, A)` runs and binds `A`;
  - `Return(Free(g), A)` fixes `g := Value`, runs, and binds `A` (note: any
    non-unit `A` already fixed `g := Value` via `grade_watchers`);
  - `Free` unifies the computation with `F^p α` for fresh `α`, runs, and binds
    `α`.
- **Demanding `String` from the bound name afterwards never selects capture.**
  An unconstrained computation variable committed to `F^p α` by an earlier
  `let` will disagree with a later `Command` join on the same variable; putting
  the constraining use first establishes `Command` before `bind_rhs` runs.
- **End-of-unit finalisation.** After the pass walks all phrases (checking any
  host-file options inline), `Generator::finish` checks deferred argv `gates`,
  attaches `unit_reads` notes on error, and sorts errors stably by span. For
  `Unit::Module`, `undecided_exports` refuses any public export reaching a
  rank-zero weak node. Only on success does `typecheck` snapshot `Define`
  schemes (`snapshot_closed`), build `Toplevel.admits` (`snapshot_site`), and
  — when `pending_sites` is non-empty — run `SiteSealer` to replace each
  boundary `Exec`'s `Site::placeholder()` allocation (matched by `Arc::ptr_eq`)
  with a sealed `Site` under one fresh `UnitId`.

## Trade-offs accepted

- **Left-to-right sensitivity at `let` on unconstrained parameters.** A block
  like `{ |f| let y = !$f; if true { !$f } else { echo a } }` commits `f` to
  `Returns α` at `let y` and then refuses the `if` join, whereas placing the
  `if` before `let y` captures. Accepting this mild left-to-right discipline
  eliminates the entire suspended-match solver, pending IR phase, and readback
  pass.
- **Explicit force of returned blocks.** Calling a computation that produces a
  function requires `!{make 1} 2` or `let h = make 1; h 2`, matching CBPV's
  explicit `force` discipline with no silent coercion at call sites.

## Where

- `core/src/ty/site.rs`: `Node`, `Shape`, `GradeShape`, `Fields`, `Tail`,
  `check_graph`, `Site` (`Site::placeholder`, `Site::check`), `UnitId`.
- `core/src/ty/scheme.rs`: `Scheme`, `Closed` (`Closed::new` via `check_graph`),
  `Binders`.
- `core/src/ty/fmt.rs`: `Display for Scheme` directly over `Scheme`'s flat node
  graph with DFS cycle-header μ-binders.
- `core/src/typecheck/unify.rs`: `Unifier`, `SchemeId`, ranked union-find arena,
  undo trail, Hopcroft–Karp / Huet unification, `grade_watchers`, `monomorphic`,
  `generalize`, `instantiate`, `import_closed`, `snapshot_scheme`,
  `snapshot_closed`, `snapshot_site`.
- `core/src/typecheck/generate.rs` and `generate/{call,control,data,scope}.rs`:
  single-pass `Generator`, `bind_rhs`, `apply_args`, `finish`.
- `core/src/typecheck.rs`: `typecheck`, `undecided_exports`, `SiteSealer`,
  `arm_stands_in`, `binding_value_scheme`.
- `core/src/ir.rs`: phase-free CBPV IR parameterised only by `IrData`.

See [[internals/type-inference|type inference]],
[[internals/compilation-ladder|the compilation ladder]],
[[design/capture|grades and capture]],
[[invariants/schemes-leave-closed|schemes leave closed]], and
`docs/SPEC.md` §§17.3–17.9.
