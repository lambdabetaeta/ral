---
generated_at_commit: b1ae6b5a
generated_at_date: 2026-12-10
covers_paths: [core/src/ir.rs, core/src/ir/]
---

# Map: core / IR

`core/src/ir.rs` is the [[design/cbpv|call-by-push-value]] intermediate
representation — the target of [[map/core/elaboration|elaboration]] and the input
to the [[map/core/evaluator|evaluator]].

A runtime program is a `Toplevel { phrases, admits }`: `admits` holds imported
bindings' first-use contracts for readmission before execution; each
`Phrase` — `Define` (a top-level `let`, one scheme per name the
pattern binds,
[[internals/type-inference|type-inference]]) or
`Run` (anything else) — runs in order, extending the
session environment the next phrase sees. `Toplevel::referenced_names` is
the phrase-level analogue of the `Comp`-level walk below, for the same lease
ledger.

**One IR grammar is parameterised by representation alone (`D: IrData = RuntimeData`).**
`Val`, `CompKind`, `Prim`, `Exec`, their operand types, and shared-node aliases
take `<D: IrData = RuntimeData>` (with `Phrase<S = DefineSchemes, D: IrData =
RuntimeData>` also parameterised by its `Define` scheme payload). Elaborator
output (`Phrase<()>`), checked IR, and runtime IR share the same `Comp`/`Val`
grammar; only checked IR carries sealed `Site`s on boundary `Exec`s and
schemes on `Phrase::Define` ([[map/core/typecheck|typecheck]]).

`IrData` selects the byte, scheme and site leaves and a node's fields:
`RuntimeData` uses `Bytes`, `Arc<Scheme>`, `Arc<Site>` and a persistent
`imbl::OrdMap`, sorted and distinct by construction; marshal-private `RawData`
uses `String`, `RawGraph`, `RawSite` and the pair sequence as written, which
`marshal/read/ir.rs` checks on admission.
`Val<D>::Bytes` holds `D::Bytes`; `DefineSchemes<D::Scheme>` holds the
representation's definition schemes. Serde bounds terminate at these associated
leaves, retaining `Phrase`'s separate scheme bounds without requiring serde on
representation markers or recursive whole-tree bounds. Marshalling writes
runtime IR directly and structurally decodes the same grammar as raw IR.
`marshal/read/ir.rs` admits it before `ValClos::closure`, checking base64 and
checking every nested linked-module scheme with `Scheme::new` and every site
with `Site::new`, while preserving metadata and JSON paths ([[map/core/transport|transport]]).

The runtime value types, `ValClos`, `VClosRef`, `View`, `ListRef`, `MapRef`,
`Env` and `Binding`, live in `core/src/ir/{value,env}.rs` and `ir/value/`
([[map/core/shell-state|shell-state]],
[[decisions/261112_runtime-values-are-value-closures|runtime-values-are-value-closures]]).

Values, computations and shared nodes:

- `Val` — inert data: `Unit`, `String`, `Int`, `Float`, `Bool`, lists, records,
  maps, variants, thunks, variables, and runtime constants `Bytes`, `Builtin`
  and `Handle`. The elaborator writes none of those three; `Builtin` and
  `Handle` are serde-skipped and occur only at a value closure's root,
  crossing as `marshal::wire::Value::{Builtin, Handle}`.
  Forming a value executes no computation. Collection and thunk syntax share
  their `Arc` nodes: `Val::Thunk(Arc<ThunkNode>)`,
  `Val::List(Arc<ListNode>)`, `Val::Record`, and `Val::Map` (each
  `Arc<FieldsNode>`, entries sorted by key; the elaborator refuses a key
  written twice) hold only a **plain** literal — no spread, no computed key. `Val` itself stays
  unspanned; every position onto which the checker narrows while emitting a
  constraint carries `Spanned<Val>`.
- `Node<S> { shape: S, occ: OnceLock<Occ> }` is IR that closes: a shape plus
  what it mentions, computed on first use. `Node::new(shape)` hands back the
  `Arc<Self>` every holder shares; `shape()` lends the shape back, `occ()`
  (`pub(crate)`) walks it once through `Occ::of`, which sorts and dedups its
  `Mentions`, so a node built at run time pays only if something restricts to
  it. `ThunkNode = Node<Arc<Comp>>`, `GroupNode =
  Node<Box<[(Name, Arc<Comp>)]>>`, `ListNode =
  Node<imbl::Vector<Spanned<Val>>>`, `FieldsNode = Node<Fields>` with
  `Fields` the `IrData` map. `PartialEq` compares shapes; serde carries the
  shape alone (`Node::from`/`Into` the shape), so decoding a node off the wire
  recomputes its occ rather than trusting one that rode along — `Val`'s own
  tests (T4) check a node crosses as its shape.
- `Occ(Arc<[Name]>)` is a node's mentioned names, sorted and distinct by
  construction. `Occ::of(shape)` is the shared builder for nodes and boxed
  residual lambdas. `len` and `contains` (binary search) support lookup
  without scanning.
- `Name = Arc<str>` is every identifier the IR binds or mentions:
  `Val::Variable`, a variant's label, the pattern's names (the syntax's own
  `Pattern`), a `Rec` group's members,
  `CommandName::Bare`, and `Env`'s keys. A bind, a capture and a label clone a
  pointer.
- `Val::Variant { label, payload: Box<Val> }` always carries a payload;
  elaboration supplies `Unit` for a bare tag. Runtime `ValClos::variant`
  shares its payload's syntax and capture; `View::Variant`'s payload is a
  borrowed value, which reads as `()` for a bare tag.
- `CompKind::Prim(Prim)` computes on value operands only. `Prim::List`
  holds `ValListElem` entries or spreads; `Prim::Map` holds
  `MapEntryV::{Entry(Spanned<Val>, Spanned<Val>), Spread(Spanned<Val>)}`;
  `Prim::Update` holds one record base and named replacement fields.
  Operand computations hoist into surrounding binds in written order.
  Assembly may cost O(data) and fail, but runs no operand computation.
  Plain literals remain values.
- `Comp` — effectful, sequenced computation. `Comp` wraps a `CompKind` plus an
  optional `Span` for error reporting (synthetic nodes carry `span: None`).

**Computations partition into control, primitives and shell.** The core
constructors are the control forms `Return`, `Force`, `Lam`, `App`, `Bind`,
`Seq`, `Rec`, `If`, `Case`, `Try`, `Guard`, `Capture`, and the value-only
operations in `Prim`.
`Prim::operands` is the common operand traversal.

- `Guard { acquire, body, release }` holds three `Val` operands.
  `Mentions` traverses all three.
  Acquisition is shielded, then body receives the resource, then release
  receives resource and ending. The result type and grade are the body's.
- `Lam` binds one `Name`; destructuring parameters use `Bind` after the
  lambda chain. `Pattern::{Wildcard, Name, List, Record}` and `FieldPattern`
  are defined in `ir/pattern.rs`.
- `App { head, args: Box<[Spanned<Val>]> }` applies a computation to values,
  with no spread. `Bind` takes a pattern; `Seq` discards a computation's result
  without generalisation.
- `Exec`, `Pipeline`, `Redirect`, `Within`, `Grant`, `Spawn`, `Gather`,
  `Audit`, `Tilde`, and `Use` form the shell layer. Runtime-only
  `CompKind::Builtin { builtin, args }` is δ (serde-skipped in both
  directions): a cached builtin η-expansion's λs bind `args`, and its
  environment binds `builtin` to the entry itself. `Mentions` includes all
  these names; the elaborator writes none, and no runtime body enters
  inference. `ValClos::block` tells an ordinary thunk from an η residual for
  callers that need it, such as `HandlerEntry::vet`.
  Partial builtins are boxed λ residuals; marshalling writes their builtin
  name, environment row and supplied count, then rebuilds the receiver's η
  suffix through `BuiltinEntry::residual`. δ itself never crosses.
  Boundary partials remain expanded over `Exec`, retaining their per-use
  checked site
  ([[decisions/261112_runtime-values-are-value-closures|runtime-values-are-value-closures]]).
- `Use(Arc<Module<D>>)` holds `Toplevel<D>` and its `SourceOrigin`.
  Elaboration links the one written path at check time; no path lookup remains
  for evaluation. The module is checked and run under Σ alone, and its public
  schemes contain no weak variables. Raw module schemes are admitted through
  `Scheme::new` recursively on child read.
  `Toplevel::exported_schemes` supplies the importer's record type and the
  evaluator's public-name projection. Marshalling carries the linked tree
  and origin, so a closure containing `use` reads no file when resumed.
- `Within { opts, body }` and `Grant { caps, body }` carry their options as
  one spread-free `Arc<FieldsNode>`, the same node as a record literal.
  `handlers:` is an ordinary map-valued field; no handler-specific AST or IR
  survives. An absent field and `handlers: [:]` still install different scopes.

See [[invariants/ir-pure-cbpv|the IR invariant]] for the classification rule.

**The checker builds explicit verdicts into the IR.** Single-pass inference
constructs checked nodes directly beside their types, inserting capture/decode
at command bindings and stamping `Site::placeholder` on boundary calls; end-of-unit
finalisation snapshots `Define` schemes, builds `Toplevel.admits`, and
seals boundary sites under one fresh `UnitId` through `SiteMap`, a rebuild of
the tree with each `Exec` site replaced by its image under a closure the
checker supplies; a recursive group is rebuilt once, so its projections share
one image. Site graphs may retain free weak
variables; they need not be ground. A stored name whose scheme reaches a weak
residual beneath a thunk or handle is statically unusable in a later unit.
Accepted residual occurrences are plain variables; `Toplevel.admits` checks
their existing data before execution, not future arguments, results or handle
payloads. Every evaluated `Toplevel` has passed this check
([[invariants/schemes-leave-closed|scheme invariants]]).

- `CompKind::Pipeline` is a struct variant `{ stages }`. The form's value is
  its final stage's. There is no per-stage type field, because every
  interior edge is an operating-system byte pipe
  allocated from stage position and no rule relates one stage's type to its
  neighbour's
  ([[decisions/260809_pipes-are-positional-byte-wires|pipes-are-positional-byte-wires]],
  [[map/core/typecheck|typecheck]]).
- `CompKind::If { cond, then, else_ }` and `CaseArm { tag, body }` carry their
  arms as `Spanned<Val>`: a thunk the form forces if it chooses it. A literal
  `{ … }` is that thunk, and so is a name holding one, so both are forced the
  same way; the elaborator refuses any other atom in arm position
  (`Elaborator::elab_arm`).
- `CompKind::Case { scrutinee, arms: Vec<CaseArm> }` is Levy's sum eliminator:
  a `CaseArm` is a tag and the thunk of a function of its payload to run, so
  the alternatives are a list fixed at parse time and every arm is a node the
  checker builds — an `if` with as many branches as the row has labels
  ([[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]]).
- `Prim::Index { target, key }` carries one `Spanned<Key>`:
  `Label(Str)`, `Position(usize)` or `Data(Val)`. The key's form is explicit;
  no pass infers it from a `Val`. `Mentions` traverses only `Data`; the checker
  requires a record, list or map, respectively.
  An index chain is a sequence of these primitives joined by binds.
- `Exec { head, argv, redirects, site }` is an external or builtin call;
  `site` is the `Site` the checker sealed at a boundary call, against which
  the boundary admits its value, and `None` for every other head.
- `CompKind::Capture(Arc<Comp>)` is the kernel half of the checker's one
  coercion: run the body, which is `F^w Unit`, collect what it writes, and return
  those bytes exactly — total and lossless. `Prim::Decode(Val)` is the
  other half: read that `Bytes` value as text, one trailing terminator dropped
  and a strict UTF-8 decode, which is the partial step — the kernel's `decode`
  takes a value, so it reads a bound variable rather than nesting a `Comp`.
  [[map/core/typecheck|typecheck]] composes capture and decode
  (`captured_string`) as `Capture(body) to x. Prim::Decode(x)` directly around
  each command RHS a binding captures, and `Mentions`' walk descends into the
  `Capture` and the `Bind`. The reading is a node and not a command so that its
  meaning is fixed where the checker writes it
  ([[design/capture|grades and capture]],
  [[decisions/260811_a-coercion-is-syntax|a-coercion-is-syntax]],
  [[design/types|types]]). Neither has surface syntax.

- `CompKind::Rec { group: Arc<GroupNode>, index }` is the `index`-th member of
  a recursive group — `x⃗ : U C⃗ ⊢ Mᵢ : Cᵢ`, typed `Cᵢₙdₑₓ` — an n-ary
  generalisation of Levy's `rec x. M`, which is a group of one. `group`'s occ
  is the union of every member's mentions, computed once when the elaborator
  builds the `GroupNode`; every `Rec` projection of one group shares that one
  `Arc`. Inference checks a group once and memoises its member `TyId`s and
  checked group by source `Arc` identity; `SiteMap` memoises rebuilt groups by
  `Arc` identity when a unit contains boundaries.
  Each rebuilt group's occ is computed from its own shape.

Every verdict the evaluator needs from the checker is explicit: capture/decode,
sites and schemes. The runtime builds no contract IR.

`CommandName` is the structured head for external dispatch (`Bare` / `Path` /
`TildePath`); `written()` gives it back as the source spelled it, `~`
unexpanded, for a diagnostic raised before there is a `HOME` to expand it
against.

The IR owns the vocabulary it shares with the AST (`ir/pattern.rs`,
`ir/op.rs`, `ir/redirect.rs`): `Pattern` (with `names()` the one walk, and
`Display`), `BinaryOp` (`Arith`/`Compare`/`Eq`, each category its own enum), and
`Redirects` with its stream-once binding. A pattern binds names, never carries
a computation, so there is no parser syntax for elaboration to strip out
([[invariants/ir-pure-cbpv|ir-pure-cbpv]]).
`Phrase<S = DefineSchemes, D = RuntimeData>` keeps its scheme parameter
independent of representation: elaboration yields `Phrase<()>` (unchecked
terms without schemes); during inference `Phrase<LiveSchemes>` holds live
`SchemeId`s until `typecheck` snapshots them into `DefineSchemes`.
Child reads reconstruct `Toplevel` only after raw IR admission, so the
evaluator cannot be handed unchecked IR. `Exec::argv` is `Argv`, a newtype
over list slots admitting spreads (`positional()`, `arity()`). Value
application instead has a fixed slice of arguments.

`Mentions` (`pub(crate)`) is the trait a `Comp`, a `Val`, and each of the four
node shapes implement: `fn mentions(&self, out: &mut Vec<&Name>)`, one
exhaustive, wildcard-free arm per variant. `Node::occ` uses `Occ::of` over the
node's shape to compute its own `Occ` on first use; a nested node's
`mentions` contributes its already-computed occ rather than being walked
again, so occ for a whole program is linear in program text. `Toplevel::
referenced_names` (`pub(crate)`) is the same walk, run over a phrase's `Comp`
top to bottom: the use-observation signal the
[[map/core/shell-state|binding-lease ledger]] renews on
([[internals/binding-leases|binding-leases]]). What a
value captures uses the same occurrence sets: `ValClos::close` and
`ValClos::thunk` restrict at formation; `close` additionally pulls Σ-only
direct names into ρ.
Component reads share that ρ without another restriction
([[decisions/260926_a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]).

This shape is what the prelude bake serialises with `postcard`; adding a field to
`CompKind`, `Val`, or `Pattern` invalidates every emitted blob (see
[[map/core|core]] and `core/src/shell/boot.rs`). `docs/SPEC.md` gives the formal CBPV account.
