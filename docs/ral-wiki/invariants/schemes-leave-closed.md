# Schemes leave closed

**A `Scheme` leaves the unifier that minted it only as a `Closed` self-contained
flat node graph.** `Scheme` and `Site` share the flat graph representation
`Arc<[Node]>` plus `root: Id` (`core/src/ty/site.rs`, `core/src/ty/scheme.rs`):
every edge is an in-bounds slice index `Id`, every cycle is a direct `Id`
back-edge, and every free value, computation, or open-row node carries its own
inline `kind`, `deep`, and `weak` (`rank == 0`) metadata. Open schemes —
unlisted foreign unifier IDs — are unrepresentable by construction.

**Closedness is a type.** `Closed` (`core/src/ty/scheme.rs`) validates every
node index via `check_graph` (refusing an out-of-bounds root or child edge
with `DecodeCause::DanglingNode`) and has three construction routes:

- `Unifier::snapshot_closed` (`core/src/typecheck/unify.rs`), run after a unit
  finishes without error;
- `Binders::close` (`core/src/ty/scheme.rs`), a builtin's own binder supply,
  lowering a finite type into a `Scheme` without a live unifier;
- `Closed::new`, used by checked deserialisation and explicit raw-scheme
  admission, which refuses any dangling node index at its JSON path.

Every runtime carrier past a unit holds `Closed`: `Phrase::Define`'s schemes
in a checked `Toplevel`, the present schemes in `SessionSchemes`, and the
build-time prelude bake. The IR's `IrData` representation axis keeps runtime
schemes `Closed` (`RuntimeData`) and raw wire schemes `Arc<Scheme>`
(marshal-private `RawData`); runtime `Closed` is never weakened. The child
reader admits environment binding schemes with `Closed::new`, and
`marshal/read/ir.rs` applies the same check to every definition scheme in every
recursively linked module before `ValClos::closure`, reporting any bad node
reference as `DanglingNode` at its complete JSON path.

Live `SchemeId`s exist only inside a unit:

- During the single inference pass, `Phrase::Define` holds its binders' live
  `SchemeId`s (`LiveSchemes`). Only after `Generator::finish` (and, for modules,
  `undecided_exports`) succeeds does `typecheck` snapshot them into `Closed`
  via `snapshot_closed`.
- `binding_value_scheme` checks a hook body in a region, generalises its thunk
  at rank zero, calls `finish`, and exports `snapshot_closed` only on success.
  `arm_stands_in` checks a persistent handler and returns only a verdict;
  handler entries carry no schemes.
- Every session binding carries a `Closed` scheme; captured block locals in
  hook or handler closure re-inference may lack one and receive a fresh
  rank-zero monomorphic node (`WeakSource::Host`).

**Importing a `Closed` graph preserves ranks, kinds, and sharing without
aliasing.** `Unifier::import_closed` allocates every `weak == true` node at
rank `0` (with `WeakSource::Residual`) and every `weak == false` node — and
every constructor and grade — at `GENERIC`, preserving node sharing and cycles
through a per-import `node_map`. When a use site calls `instantiate`, only the
`GENERIC` subgraph is copied at the current rank; rank-zero weak nodes stay
shared directly across the unit
([[decisions/260930_a-let-generalises-what-is-not-weak|a let generalises what is not weak]]).
Free grades carry no `weak` bit and are always quantified on export.

**Closed does not mean decided, or importable.** A `Closed` scheme may carry
`weak == true` nodes from a boundary in an earlier unit. A stored name is
statically unusable in a later unit if `Scheme::delays_weak` reaches any
`weak == true` value, computation, or open-row node beneath `Shape::Thunk` or
`Shape::Handle` (covering both arguments and results). The graph walk tracks
`(Id, delayed)`, so a shared cyclic node reachable in both data and delayed
contexts is judged in both.

A weak residual only in existing first-order data is instead readmitted via
`Toplevel.admits` against the later unit's solved type before execution. A
decided function beside undecided data is allowed; a quantified parameter
(`weak == false`) is not a weak residual. Module public schemes are stricter:
`undecided_exports` refuses any weak node reachable from a public definition
([[decisions/260606_cacheless-module-loader|closed linked modules]]).

One consequence: α-equivalence is **not** quotiented. `Scheme`'s `PartialEq` is
structural on its node array and variable tags, so two schemes minted by
unrelated unifier runs may compare unequal even when they denote the same
∀-type. Comparisons across runs go through `Scheme`'s `Display`
(`core/src/ty/fmt.rs`), which assigns canonical Greek letters and discovers
cycle headers by DFS.

See [[internals/type-inference|type-inference]] and
[[decisions/261206_single-pass-graph-hm|single-pass graph HM]].
