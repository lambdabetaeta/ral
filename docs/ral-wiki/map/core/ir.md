---
generated_at_commit: 3a2345d70025a730cf128e0f8c1b2e7d59d4109d
generated_at_date: 2026-12-23
covers_paths: [core/src/ir.rs, core/src/ir/tests.rs]
---

# Map: core / IR

**`core/src/ir.rs` is the one pure syntactic `Val`/`Comp` [[design/cbpv|call-by-push-value]] grammar, parameterised only by representation (`D: IrData = RuntimeData`).** Elaborator output, checked IR and runtime IR share it; the partition rule is [[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]], the checked-IR decision [[decisions/261102_the-checked-ir-is-the-calculus|the-checked-ir-is-the-calculus]].

- `IrData`, `RuntimeData` — the leaves a tree carries: scheme, site, and a record or map node's fields (`BTreeMap` at runtime; `Vec` on the wire). `marshal/wire.rs` instantiates the same grammar with its private `RawData`, which `marshal/read/ir.rs` admits ([[map/core/transport|transport]]).
- `Toplevel { phrases, admits }` and `Phrase::{Define, Run}` — a unit; `admits` are first-use contracts for stored names, readmitted before the unit runs. `Module { top, origin }` is a linked `use`. `Toplevel::exported_schemes` and `referenced_names` (the binding-lease signal, [[internals/binding-leases|binding-leases]]) read a unit.
- `Val` — pure syntactic data with no runtime-only variants: `Unit`, `String`, `Int`, `Float`, `Bool`, `Variable`, `Thunk`, `List` (`Box<[Spanned<Val<D>>]>`), `Record`, `Map` and `Variant`. `Key::{Label, Position, Data}`, `ValListElem` and `MapEntryV` carry the written form of an index, spread or entry.
- `Comp` is `Spanned<CompKind>`. `CompKind` has the control forms (`Return`, `Force`, `Lam`, `App`, `Bind`, `Seq`, `Rec`, `If`, `Case`, `Try`, `Guard`, `Capture` — with `Arc<Comp<D>>` arms on `If`, `CaseArm` and the `rest` of a `Case`), `Prim`, and the shell layer (`Exec`, `Pipeline`, `Redirect`, `Within`, `Grant`, `Spawn`, `Gather`, `Audit`, `Abbrev`, `Use`).
- `Prim` — operations on values only: `Binary`, `Negate`, `Not`, `Render`, `Concat`, `Decode`, `Index`, `Update`, `List`, `Map`; `Prim::operands` is the common traversal.
- `Exec { head, argv, redirects, site }` with `CommandWord`/`CommandName` (the structured head) and `Box<[ValListElem<D>]>` (argument slots admitting spreads). `argv_positional` and `argv_arity` recognise spread-free arguments; `site` is the sealed boundary type, `None` off a boundary.
- `Node<S>`, `Occ`, `Mentions` — a node shares its shape with the names it mentions, computed on first use; `ThunkNode`, `FieldsNode` and `GroupNode` are the aliases. Serde carries the shape alone, so a decoded node recomputes its occ.
- `synthetic` and `is_synthetic` mint and recognise compiler-written names (`%…`).
- `SiteMap` — rebuilds a tree with each `Exec` site replaced by its image; used when the checker seals a unit ([[map/core/typecheck|typecheck]]).
- Shared surface vocabulary (`Name`, `Pattern`, `BinaryOp`, `Redirects`) lives below `ir` in [[map/core/syntax|syntax]].

Evaluated runtime values and `Env` live in `shell/runtime/` ([[map/core/shell-state|shell-state]], [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]). The prelude bake serialises this grammar, so changing it invalidates baked blobs ([[map/core/prelude|prelude]]). Formal account: `docs/SPEC.md`.
