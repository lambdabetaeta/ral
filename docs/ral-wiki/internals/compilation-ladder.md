---
verified_at_commit: 5eeb5c91c
verified_at_date: 2026-12-24
anchors: [compile_and_typecheck, CompileError, elaborate, Refusal, Loader, Unit, SessionSchemes, Phrase, Toplevel, Generator, SiteCell, compile_run, LoadError]
---

# The compilation ladder: source to checked IR

**Source descends text → tokens → flat AST → CBPV IR → checked IR, and each rung owns one job: the parser classifies heads, the elaborator alone desugars and links modules, the checker alone inserts captures, suspensions and call splits and seals boundary sites.**

`compile_and_typecheck` (`core/src/compile.rs`) runs the whole descent on the compile stack, parse then elaborate then typecheck, and returns a `Toplevel` or a `CompileError` that is `Parse`, `Elaborate`, `Types` or `Use`.

## The rungs

- **Text → tokens.** One lexer, whose mode is set by the innermost open delimiter ([[map/core/syntax|syntax]]).
- **Tokens → flat AST.** The parser builds one flat `Ast` over syntax's own shared forms (`Name`, operators, `Pattern`, `Redirects`). It classifies heads (`^…`, a path word, which is short for `^` before it, a value, bare) and does no desugaring.
- **AST → CBPV IR.** The elaborator (`elaborate<E>`) is the one phase that knows surface sugar, parametric in its module-loading refusal `Refusal<E>` so it depends on neither the checker nor `compile` ([[map/core/elaboration|elaboration]]).
  - It enforces the [[design/cbpv|value/command split]]: an effectful sub-expression is bound to a fresh temporary, and the binds fold into `Bind` chains.
  - It resolves bare command heads against lexical scope.
  - It splits each stretch of block definitions (`elaborator/group.rs`) into strongly connected groups along the references resolution finds; each group lowers to an n-ary `Rec` with a projection per member.
  - `a; b` is `Seq`; a written `let`, including `let _`, is `Bind`; destructuring becomes binds after the lambda chain, located at the parameters.
  - One rule orders evaluation: a form's operands hoist in written order, all before the form itself. So a redirect's operand takes its place among a call's arguments, all splices of a string run before any is rendered, and all keys of `$x[…][…]` before any read. The machine sees only the nesting of the `Bind`s.
  - A spread into a written value head or a lexically bound head is refused here ([[invariants/a-spread-fills-only-an-argv|a-spread-fills-only-an-argv]]), and so is a key written twice in one literal.
  - Every error of the source is collected and reported at once (`Refusal::Static`); a module loads only while there is none, and its refusal (`Refusal::Use`) is reported only if none follows. `compile.rs` lowers `Refusal<UseRefusal>` into `CompileError`.
  - `use` takes one written path. The `Loader<'_, E>` callback resolves it during elaboration against the session's environment and grant, checks the module against Σ alone, and links its `Toplevel` into `Use`; a check-time chain bounds depth and refuses cycles ([[design/modules|modules]]).
  - The top level is a list of `Phrase`s (`Define` or `Run`). What the elaborator emits carries no parser syntax ([[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]]).
- **IR → checked IR.** Single-pass Algorithm J builds the checked IR directly ([[internals/type-inference|type-inference]]).
  - It is the only rung that inserts `Capture` and `Decode`, at a `let` or `guard` acquisition ([[design/capture|capture]]); the evaluator executes them and does not decide where they belong.
  - It generalises at each `Bind` along the groups the elaborator found.
  - It gives each boundary call an empty `SiteCell` and fills them all under one unit id when the unit succeeds; an erroneous unit is refused whole and its IR discarded ([[invariants/a-boundary-returns-data|a-boundary-returns-data]]).
  - A pipeline stage carries nothing: every interior edge is a positional byte pipe ([[design/pipelines|pipelines]]).

## What a unit is

`Unit::{Script, File, Host(&'static Table), Module}` states what a text is. A host file's tail is checked against its table during inference ([[internals/type-inference|type-inference]], [[design/records-and-maps|records-and-maps]]); a module's public definitions must be decided ([[invariants/schemes-leave-closed|schemes-leave-closed]]), and those of a file or host file beneath a thunk or handle ([[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a-weak-type-beneath-a-thunk-does-not-cross-units]]).

## The session seeds the check

A check is seeded from the live session: one `SessionSchemes` carrying the name-to-scheme map, handled names for diagnostics, and the host's manifest. A binding made in one run enters the next run's check at its inferred scheme, and a host installs a session value with an explicit scheme, so every session binding has one. Head typing and argument gates depend only on Σ and lexical bindings, never on the dynamic handler stack.

## Entry

A run registers its root text before compiling it, because linking a module may register another source before the root's check finishes (`compile_run`). The blocks and recursive groups of a checked term hold the text they were written in (`Toplevel::holding`), so they outlast its run. Host source loads (`shell::load`) return `LoadError` (`Compile { context, rejection } | Run(Break)`), keeping static compiler rejections distinct from runtime errors. Running the checked `Toplevel` is [[internals/a-run-end-to-end|a-run-end-to-end]]; the prelude's compilation is [[map/core/prelude|prelude]]; the machine is [[internals/evaluator-machine|evaluator-machine]].

See also [[design/types|types]], [[map/core|core]]. The formal account is `docs/SPEC.md`.
