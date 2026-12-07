# Schemes leave closed

**A `Scheme` leaves the unifier that minted it only as a self-contained,
checked type graph.** `Scheme`, `Site` and the types a diagnostic shows are
one `Graph` (`core/src/ty/site.rs`): value and computation nodes in two arrays
under distinct index types, every edge an index into them, every cycle a
direct back-edge, and every free value, computation, or open-row node carrying
its own inline `kind`, `deep`, and `weak` metadata. Open schemes — foreign
unifier ids — are unrepresentable by construction.

**Closedness is a type.** `Graph::new` is the only constructor, and refuses a
graph unless every index lies in bounds (`DanglingNode`), each variable is
described once (`VariableConflict`), and every cycle crosses a data
constructor (`UnguardedCycle`). Height is not checked: a type may stack several
of the unifier's bounded bindings, so walkers past it index unchecked and
recurse along height under `on_graph_stack`. A scheme is built by:

- `Unifier::snapshot_scheme` (`core/src/typecheck/unify/graph.rs`), run after
  a unit finishes without error;
- `Binders::close` (`core/src/ty/scheme.rs`), a builtin's own binder supply,
  lowering a finite type into a `Scheme` without a live unifier;
- checked deserialisation, which decodes a `RawGraph` and refuses it through
  `Graph::new` at its JSON path.

Every runtime carrier past a unit holds `Arc<Scheme>`: `Phrase::Define`'s
schemes in a checked `Toplevel`, the present schemes in `SessionSchemes`, and
the build-time prelude bake. The IR's `IrData` representation axis keeps
runtime schemes and sites checked (`RuntimeData`) and wire ones raw
(marshal-private `RawData`: `RawGraph`, `RawSite`). The child reader admits
environment binding schemes with `Scheme::new`, and `marshal/read/ir.rs`
applies the same check to every definition scheme in every recursively linked
module, and `Site::new` to every boundary site, before `ValClos::closure`.

Live `SchemeId`s exist only inside a unit:

- During the single inference pass, `Phrase::Define` holds its binders' live
  `SchemeId`s (`LiveSchemes`). Only after `Generator::finish` (and, for modules,
  `undecided_exports`) succeeds does `typecheck` snapshot them.
- `binding_value_scheme` checks a hook body under `generalizing`, calls
  `finish`, and exports its snapshot only on success. `arm_stands_in` checks a
  persistent handler and returns only a verdict; handler entries carry no
  schemes.
- Every session binding carries a scheme; captured block locals in hook or
  handler closure re-inference may lack one and receive a fresh rank-zero
  monomorphic node (`WeakSource::Host`).

**Importing a scheme preserves ranks, kinds, and sharing without aliasing.**
`Unifier::import_scheme` allocates every `weak` node at rank `0` (with
`WeakSource::Residual`) and every other node — constructors and grades
included — at `GENERIC`, preserving sharing and cycles through a per-import
map from node index to slot. When a use site calls `instantiate`, only the
`GENERIC` subgraph is copied at the current rank; rank-zero weak nodes stay
shared directly across the unit
([[decisions/260930_a-let-generalises-what-is-not-weak|a let generalises what is not weak]]).
Free grades are always quantified
([[internals/type-inference|type inference]]).

**Closed does not mean decided, or importable.** A stored scheme may carry
`weak` nodes from a boundary in an earlier unit. A stored name is statically
unusable in a later unit if `Scheme::delays_weak` reaches any weak value,
computation, or open-row node beneath `ValShape::Thunk` or `ValShape::Handle`
(covering both arguments and results). The walk tracks `(node, delayed)`, so a
shared cyclic node reachable in both data and delayed contexts is judged in
both.

A weak residual only in existing first-order data is instead readmitted via
`Toplevel.admits` against the later unit's solved type before execution. A
decided function beside undecided data is allowed; a quantified parameter
(`weak == false`) is not a weak residual. Module public schemes are stricter:
`undecided_exports` refuses any weak node reachable from a public definition
([[decisions/260606_cacheless-module-loader|closed linked modules]]).

One consequence: α-equivalence is **not** quotiented. `Scheme`'s `PartialEq` is
structural on its node arrays and variable tags, so two schemes minted by
unrelated unifier runs may compare unequal even when they denote the same
∀-type. Comparisons across runs go through `Scheme`'s `Display`
(`core/src/ty/fmt.rs`), which names variables in order of appearance and
discovers cycle headers by a scan.

See [[internals/type-inference|type-inference]] and
[[decisions/261206_single-pass-graph-hm|single-pass graph HM]].
