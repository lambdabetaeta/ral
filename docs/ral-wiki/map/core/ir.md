---
generated_at_commit: 8680f34d
generated_at_date: 2026-12-15
covers_paths: [core/src/ir.rs, core/src/ir/env.rs, core/src/ir/op.rs, core/src/ir/pattern.rs, core/src/ir/redirect.rs, core/src/ir/value.rs, core/src/ir/value/list.rs, core/src/ir/value/map.rs, core/src/ir/tests.rs]
---

# Map: core / IR

**`core/src/ir.rs` is the one `Val`/`Comp` [[design/cbpv|call-by-push-value]] grammar, parameterised only by representation (`D: IrData = RuntimeData`).** Elaborator output, checked IR and runtime IR share it; the partition rule is [[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]], the checked-IR decision [[decisions/261102_the-checked-ir-is-the-calculus|the-checked-ir-is-the-calculus]].

- `IrData`, `RuntimeData` — the leaves a tree carries: bytes, scheme, site, and a record's fields. `marshal/wire.rs` instantiates the same grammar with its private `RawData`, which `marshal/read/ir.rs` admits ([[map/core/transport|transport]]).
- `Toplevel { phrases, admits }` and `Phrase::{Define, Run}` — a unit; `admits` are first-use contracts for stored names, readmitted before the unit runs. `Module { top, origin }` is a linked `use`. `Toplevel::exported_schemes` and `referenced_names` (the binding-lease signal, [[internals/binding-leases|binding-leases]]) read a unit.
- `Val` — inert data: literals, `Variable`, `Thunk`, `List`, `Record`, `Map`, `Variant`, and the runtime-only `Bytes`, `Builtin`, `Handle`. `Key::{Label, Position, Data}`, `ValListElem` and `MapEntryV` carry the written form of an index, spread or entry.
- `Comp` is `Spanned<CompKind>`. `CompKind` has the control forms (`Return`, `Force`, `Lam`, `App`, `Bind`, `Seq`, `Rec`, `If`, `Case`, `Try`, `Guard`, `Capture`), `Prim`, and the shell layer (`Exec`, `Pipeline`, `Redirect`, `Within`, `Grant`, `Spawn`, `Gather`, `Audit`, `Tilde`, `Use`, and the runtime-only `Builtin`).
- `Prim` — operations on values only: `Binary`, `Negate`, `Not`, `Render`, `Concat`, `Decode`, `Index`, `Update`, `List`, `Map`; `Prim::operands` is the common traversal.
- `Exec { head, argv, redirects, site }` with `CommandWord`/`CommandName` (the structured head) and `Argv` (list slots admitting spreads); `site` is the sealed boundary type, `None` off a boundary.
- `Element` — one spanned `Val` of a list, record or map node; its `Drop` hands a nesting value to the dismantler ([[invariants/a-drop-costs-what-dies|a-drop-costs-what-dies]]).
- `Node<S>`, `Occ`, `Mentions` — a node shares its shape with the names it mentions, computed on first use; `ThunkNode`, `ListNode`, `FieldsNode` and `GroupNode` are the aliases. Serde carries the shape alone, so a decoded node recomputes its occ.
- `Name = Arc<str>`; `synthetic` and `is_synthetic` mint and recognise compiler-written names (`%…`).
- `SiteMap` — rebuilds a tree with each `Exec` site replaced by its image; used when the checker seals a unit ([[map/core/typecheck|typecheck]]).
- `ir/pattern.rs` (`Pattern`), `ir/op.rs` (`BinaryOp`), `ir/redirect.rs` (`Redirects`, which binds each stream once) — vocabulary the AST shares.
- `ir/value.rs`, `ir/value/{list,map}.rs`, `ir/env.rs` — runtime values as value closures: `ValClos`, `VClosRef`, `View`, `ListRef`, `MapRef`, `Env`, `Binding` ([[decisions/261112_runtime-values-are-value-closures|runtime-values-are-value-closures]], [[map/core/shell-state|shell-state]]); `ir/value/first_order.rs` is the first-order projection ([[map/core/transport|transport]]).

The prelude bake serialises this grammar, so changing it invalidates baked blobs ([[map/core/prelude|prelude]]). Formal account: `docs/SPEC.md`.
