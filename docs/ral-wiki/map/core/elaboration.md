---
generated_at_commit: 7eb8a81a8240044e64d8762f3560461c8dfee12e
generated_at_date: 2026-12-09
covers_paths: [core/src/elaborator.rs, core/src/elaborator/, core/src/syntax/group.rs]
---

# Map: core / elaboration

`core/src/elaborator.rs` lowers the surface AST into CBPV [[map/core/ir|IR]]. Its
sole public function is
`elaborate(ast, bindings, name) -> Result<Toplevel, ParseError>`: each `let`
becomes a `Phrase::Define`, the members of a recursive group sharing one
`Rec` group, and everything else a `Run`
([[map/core/ir|`Toplevel`/`Phrase`]]).

One `Elaborator` shares state across implementation blocks:

- `elaborator.rs`: entry point, scope and name resolution, hoisting.
- `elaborator/statements.rs`: phrases, nested statements, recursive stretches.
- `elaborator/calls.rs`: head dispatch, application, redirects.
- `elaborator/branches.rs`: conditional arms, short-circuiting, isolated hoists.
- `elaborator/expr.rs`: exhaustive AST traversal and literal lowering.

This is the one phase that knows about surface sugar: it enforces the
value/computation split by binding effectful sub-expressions to fresh temporaries
(threading a *binds* accumulator and folding it into `Comp::Bind` chains at
statement boundaries via `wrap_binds`). No parser syntax survives — the IR the
elaborator hands on carries no surface conveniences
([[invariants/ir-pure-cbpv|ir-pure-cbpv]]).

A temporary is named by `ir::synthetic(tag, n)`, `%var1`, `%eta1`, …: a `%`
never starts a token's identifier, so no source text names a compiler-written
binder and `Elaborator::gensym` needs no skip-bound guard. `ir::is_synthetic`
is the one reader the checker's diagnostics ask, so a temporary never leaks
into an error sentence and a user's own `_variant` is never mistaken for one.
A `let`'s temporaries wrap its right-hand side rather than its `Bind`, since
only the right-hand side reads them.

It also resolves command heads against lexical scope
(`Elaborator::lexical_scopes`), realising the data-vs-authority split of
[[design/scoping|scoping]]:

- a bare name in scope becomes an application of the bound value;
- an unbound bare name becomes `Comp::Exec` against the command namespace;
- `^name`, `./x`, `~/x` heads select external / path / tilde-path dispatch
  directly.

The prelude's exports and the caller's live bindings (REPL env, tool harness) are
pre-loaded into the outermost scope.

`script` is the file the compiling source was read from (`SourceOrigin::file`),
and `$SCRIPT` bakes to it, shown, as a `Val::String` rather than a
`Val::Variable` lookup (`Elaborator::variable_val`), so self-location is
lexical by construction. A virtual source (the REPL, `-c`, a hook, an embedded
`<…>` source) has no file and therefore nothing to bake, and a `$SCRIPT`
reference there is a static error. A spread into a written value head or
lexically bound head is refused here too, through `Elaborator::refuse`, with
the checker's `spread_into_application` message and hint, as an elaboration
error (P0001, exit 2). Errors are parked in one `Option<ParseError>` slot and checked once
at the end, rather than threading `Result` through every traversal.

`group::parts` (`core/src/syntax/group.rs`) partitions each statement list
into statements and *stretches* of block definitions (SPEC §5.7): any
other statement ends a stretch, and so does a definition of a name the
list has already bound. `Elaborator::elab_stretch` binds all of a
stretch's names, elaborates every member, and takes the references its own
resolution sends to a member (`Elaborator::refer`) as the edges of the
stretch's dependency graph, so the graph cannot disagree with the scoping
it is read from. `group::sccs` (Tarjan) splits it into strongly connected
components, dependencies first: a component of several members, or one
member that refers to itself, becomes one `Rec` group, any other member an
ordinary binding. Only a block or lambda joins a stretch, since binding a
thunk runs nothing; no binding moves across a statement outside its
stretch. A reference from inside a member to a name that a block defines
further down the list, past the stretch, is refused unless the body binds
it above (`Elaborator::refer`). See [[map/core/typecheck|typecheck]] and
[[internals/compilation-ladder|the compilation ladder]] for why recursive
groups are kept monomorphic.

The bound/unbound head decision fixes the IR shape (App vs Exec): a bound head
elaborates to `App`, which the [[map/core/typecheck|typechecker]] resolves
against lexical bindings, builtins, and handlers; an unbound head is `Exec`,
whose typing collapses to the external case (`exec_comp_ty` →
`external_exec_comp_ty`), since a prelude function reaches the checker as a
bound `App` head, never a bare `Exec`.

A pipeline elaborates to a [[map/core/ir|`Pipeline`]] node of its stages and
nothing more: every interior edge is a byte pipe allocated from position.

An index lowers `IndexKey::{Label, Position, Data}` directly to the IR's
`Key` of the same form (`elaborator/expr.rs`); only `Data` lowers an expression
to a value. Every key operand lowers before the first read; each read is one
`Prim::Index`, joined to the next by a synthetic bind. Written names never
become generic string-valued keys.

**Operands hoist; primitives only compute on values.**

- A map literal hoists each key, then its value, and each spread in place.
  `Prim::Map` assembles the resulting values; a repeated computed key fails
  only after every operand ran. `Prim::List` handles list spreads and
  `Prim::Update` a record's single base and replacement fields.
- Interpolation first lowers every part through `to_val`, then hoists a
  `Prim::Render` for each nonliteral part in written order, followed by one
  n-ary `Prim::Concat`. All part computations precede the first rendering.
- A value head lowers through `to_val` before its arguments, then becomes
  `App { head: Force(v), args }`. `Exec` alone carries spreading `Argv`.
- A parameter chain becomes name-binding `Lam`s followed by `Bind(Return(g),
  pattern, rest)` for each destructuring parameter, at that parameter's span.
  A later plain name also uses a synthetic binder and a body bind if an
  earlier destructuring parameter binds it, preserving shadowing. Wildcards
  use synthetic names; display recovers the written patterns.
- A written sequence becomes `Seq`; a written `let _` remains `Bind` on
  `Wildcard`. Hoists use synthetic name patterns, distinguishing them from
  written continuations for failure hints.
- A bare tag gets `Val::Unit` as its payload. A form's options lower as one
  spread-free record node, hoisted, spanned and sorted. `within` lowers only
  `opts` and `body`: `handlers:` is an ordinary map-valued option, with no
  separate handler node. A plain map becomes `Val::Map`; a spread or computed
  key uses `Prim::Map` and ordinary operand hoists.

An arm of `if` and `case` elaborates to a thunk the form forces
(`Elaborator::elab_arm`): a literal `{ … }` or `{ |p| … }`, or a name holding
one. Any other atom would be hoisted and run before the form chose, and is a
parse error; every arm of an `else`-less `if`, `elsif` arms included, is
wrapped as `{ body; () }` (`elab_arm_unit`) ([[design/capture|capture]]).
Conditions and arms elaborate in source order, each condition at its own span,
so the first refusal is the leftmost; only then do the `elsif` arms fold into
nested `If`s.
