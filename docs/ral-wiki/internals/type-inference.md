---
verified_at_commit: 8bf3ec042
verified_at_date: 2027-01-01
anchors: [Unifier, Generator, Demand, Rank, SchemeId, Graph, Site, SiteCell, bind_rhs, apply_args, suspended, comp_in, generalizing, mark_weak, MAX_UNIFY_DEPTH]
---

# Type inference: single-pass Algorithm J over a ranked type graph

**Inference is one syntax-directed pass of Algorithm J over a ranked union-find graph that builds checked IR directly; ranks decide generalisation and weakness, and only closed graphs leave the unit.** The architecture is [[decisions/261206_single-pass-graph-hm|single-pass graph HM]]; [[design/types|types]] states the type language and [[map/core/typecheck|typecheck]] locates the code.

## Generate

`Generator` owns the `Unifier` and returns `(TyId, Val)` or `(CompId, Comp)` from every rule, so the checked tree is built as types are inferred.

- `apply_args` takes a call's arguments left to right. A function takes the next one, by `head ≐ param → result`; a producer is split there, by the counit `F (U C) → C` ([[design/types|types]]). What it reads is the head's type once the arguments before have told what they can: where they may decide the step, they are checked first. Among the arguments checked together, literal blocks come last, so siblings can guide their parameter types; source order is then restored.
- `run_returned` writes the split into the checked tree as `first to h. force h V…`, an ordinary `Bind` and `App`, so no later pass or machine step knows of it.
- `written_shape` is what a block's text tells: its arrows, its producers (among them the forms that are returners by their rule, `try` and `within` with the rest) and those of the blocks it returns. A recursive group is told its members' before any is checked, so a call among them splits whichever is written first.
- `comp_in` is the one judgement. It synthesises, or checks against an `Expected` type handed through tail positions: `Bind` and `Seq` pass it to their rest, and `if`, `case`, `try`, `exits`, `guard`, `within`, `grant` and `gather` make it their join target. The parts of a `try`, an `exits` or a `?` are producers, so there the target is a returner before any part is checked; an expected function is no demand on them, and meets the form's own type.
- Discarded statements, pipeline stages and scope bodies are checked against a ready producer, so a shape clash lands at the offending tail leaf ([[invariants/a-discarded-value-is-ready|a-discarded-value-is-ready]]).
- Each join arm meets the join as soon as it is checked, so later arms see what earlier ones decided. If the context fixed the join's value head first, every arm answers to the context; otherwise the first arm shapes the join and later arms answer to their peers. The parts of a `try`, an `exits` or a `?` answer to their form unless the context fixed that head or the grade, so that one which comes to a function is told to take the argument outside.
- A head is classified by Σ and lexical bindings alone: binding, value builtin, argv builtin, or external. A bound head is equated with a thunk.
- A key's form selects its projection at once: a label demands a record slot, a position a list, a computed string a map ([[design/records-and-maps|records-and-maps]]).
- `bind_rhs` decides a binding's `BindMode` once, from the right-hand side's head; the one guess it makes is recorded so a later clash can cite the binding ([[design/capture|capture]]). `Run` binds the value; `Capture` wraps the right-hand side in capture and decode; `Suspend` is a function head, typed `U(C)`.
- **A function-typed right-hand side is suspended as syntax.** `suspended` follows the written spine of the right-hand side (its `to`s, `;`s and blocks forced in place) to its tail `T` and replaces `T` with `return {T}`. By `(M to y. T) to x. N ≡ M to y. (T to x. N)` (`y ∉ fv(N)`) and `force {M} ≡ M` the prefix, hoisted `!{…}` operands included, runs once at the binding in written order, and only the function-typed tail is suspended. Any other tail (`if`, `case`, application, the force of a held block, command) is suspended whole. `coerced` applies a binder's mode, capture or suspension, in `let_` and to a `guard`'s acquisition; an acquisition is a scope body, so by typing a producer, and only capture reaches it. Types, schemes, spans and diagnostics are those of the unsuspended term; `M to x. N` then meets `M : F A` in the checked tree.
- A boundary call marks what is free in its result weak and leaves an empty `SiteCell` at the call, which is filled at the end of the unit.

## Unify

- Every type, computation, row and grade is a ranked slot in one union-find arena; classes unite by size under path-compressing `find`.
- **A failed equation rolls back.** `unify_ty`, `unify_comp` and `unify_row` run in a transaction whose undo trail restores slot writes, arena growth and grade-watch edits on `Err` ([[invariants/a-failed-equation-leaves-the-graph-clean|a-failed-equation-leaves-the-graph-clean]]).
- Compound constructors union their roots before recursing on children, so a class is removed per step and equi-recursive types terminate. A list, map, record or variant that a scheme holds and no use copies (`Unifier::shared`) is compared and never united: a union would let one use of the scheme decide what the next is told, and lowering passes through such a node without changing its rank, so it is never named as the source of a weak type. A clash beneath two types of which one is weak names the source of that one. The pairs so compared are remembered for one equation, and being finitely many they end too.
- A free class that meets a constructor takes a copy of its head over the same children and stays a class of its own. Each step still leaves fewer free classes, and every variable keeps the span that fixed it.
- A cycle crossing only thunks, arrows, `F` and handles is refused; one through a list, map, record or variant is admitted ([[decisions/260930_recursion-is-guarded-by-data|recursion-is-guarded-by-data]]).
- Rows unify in one pass with scoped labels; leftovers over a shared tail are refused ([[design/row-types|row-types]]).
- Kinds unite at the smaller; a deep kind (`nonunit`, `data`) constrains every reachable type and row ([[decisions/260930_operators-are-kinded|operators-are-kinded]]).
- Producers unify payloads first and refuse an output grade against a type that excludes `Unit`. A free grade whose payload's head or kind excludes `Unit` is entailed to `p` by a grade watch ([[invariants/output-grade-pairs-only-with-unit|output-grade-pairs-only-with-unit]]).
- **Only unification carries a depth budget**, `MAX_UNIFY_DEPTH`, reported as `TypeTooDeep`. Every other walk runs on the compile stack ([[invariants/a-term-walk-runs-on-the-compile-stack|a-term-walk-runs-on-the-compile-stack]]).

## Generalise by rank

- Each node carries a `Rank`: `Region(n)` (the unit top level is 1, each region one deeper), `Weak(source)` or `Generic`. Merging takes the meet and lowers every reachable region node.
- `generalizing` enters a region, runs its body, exits, and generalises the types the body names: every reachable node deeper than the current rank that reaches a variable or a grade becomes `Generic`, yielding a `SchemeId`. The rest is plain data and is shared by every use: copied at each, a record that holds one value twice would double at every such step. No region exists without its generalisation. `let` and pattern binding use it.
- A lambda parameter is monomorphic. `instantiate` copies only `Generic` nodes at the current rank and shares shallower ones, registering fresh grade watches on copied producers.
- There is no value restriction and no scan of the environment for free variables: rank is the environment.
- A recursive group is checked once under `generalizing`, monomorphic within itself, each member in a scope of its own, and each generalises on region exit. Group results are cached by source identity, so every projection shares one image.

## Weak residuals

- `mark_weak` lowers the free nodes of a boundary's result to `Rank::Weak`, so a clash with the shape the boundary itself gives, such as `from-csv`'s record, blames no other use; no `let` generalises a weak node, and whatever unifies with one becomes weak. A free grade stays quantified, because either grade is sound over a payload admitting `Unit`.
- A scheme leaves the unit as a closed `Graph`, with weak nodes recorded as such; importing it allocates them weak again ([[invariants/schemes-leave-closed|schemes-leave-closed]]).
- A stored name whose scheme reaches a weak node beneath a thunk or handle is refused in a later unit; weak first-order data is readmitted instead ([[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a-weak-type-beneath-a-thunk-does-not-cross-units]]). A module's public definition that reaches a weak node is refused at the definition.
- A diagnostic snapshots every type it shows into one multi-root `Graph`, so a variable they share prints as one name.

## What messages need

The graph carries two facts that no equation reads, so that an error can say what the program did elsewhere:

- **A node's witness**: the span that fixed a variable or narrowed its kind. `instantiate` keeps it, so a call that a generalised function refuses can point into the function's body. A stored scheme drops it, for another unit's spans mean nothing here. Each link and end of a row carries the use that asked for it, wherever unification puts it, so a boundary's site blames a missing field on its own read and a surplus one on what closed the record.
- **An arrow's parameter name**, from the function that writes it or the usage line of a builtin. It goes wherever the type goes: through aliases, records, partial applications, stored schemes and modules. Two functions of one type that name it differently leave it without a name.

A `Demand` carries a third, where the last part of a join that met the target ends, so that two parts that disagree are both labelled. Each call is kept as it was typed (`Call`: its head's name and type, and its arguments' spans), so that one short of arguments is told of with every parameter, and blamed whichever part of a join comes first. A second label is shown only where one place decided the matter; otherwise there is none.

What a region with an error generalises is any type, so one mistake in a definition is not reported again at each use.

## Host-file options

A host file's tail is checked against its table during the pass ([[design/records-and-maps|records-and-maps]]).

- **A total table** (the rc): the last phrase is checked by `comp_in` against a producer of the table's closed record type, so binds, sequences and join arms thread the type to the tail. A record literal or `()` there is checked key by key against its field of that type; any other value meets the type whole, and a clash is worded by the key that clashed.
- **A partial table** (a capability profile): `file_options` follows elaborated binds and sequences to the written tail and requires a written record or `()`, else T0077; a file with no phrase is T0077 too (`phrases`).
- `check_options` checks each key in source order, diagnosing unknown, refused and duplicate keys and, for a total table, one T0081 for the missing ones. A partial sub-table recurses on a written record or is T0079.
- A key's value is held to its type: a record literal at a total sub-table key by key, a list literal at a list type element by element, and anything else synthesised and met whole. The equations a key owes are made as one transaction, so the first clash is reported at its element and none holds.
- A key's type is a closed rule instantiated at each occurrence as a builtin's scheme is. A hook handler's grade alone is free, so one manifest instance types every plugin.
- Installation infers nothing: a hook or handler is checked at its key's type where the rc applies it.

## Finish and seal

- `Generator::finish` checks deferred argv gates against final heads and checks module exports. It returns errors in span order or seals the checked `Toplevel`.
- Each `Define`'s schemes are snapshotted into `Graph`s, first-use readmissions into the toplevel's admit sites, and each boundary's type into its `SiteCell`, all sites under one fresh unit id.
- Re-checking a checked tree accepts it and inserts no further capture.

See [[related/omnidirectional-type-inference|omnidirectional-type-inference]] for the road not taken, and `docs/SPEC.md` §§18–19.
