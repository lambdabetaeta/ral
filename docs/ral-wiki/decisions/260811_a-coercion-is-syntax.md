---
status: active
amended_by: [decisions/261102_the-checked-ir-is-the-calculus]
verified_at_commit: 4acbde62
verified_at_date: 2026-12-19
anchors: [captured_string, suspended, Prim::Decode, synthetic, is_synthetic, synthetic_names_are_outside_the_identifier_alphabet]
---

# A coercion is syntax, or it is not a coercion

**A term the checker inserts is kernel syntax that no session can rebind; only what the user writes is theirs to redefine.**

## Context

- `capture` yields exact bytes, and the checker composes the lossy reading step after it, so everything partial is a term the operational semantics reads.
- That step was first spelled in surface machinery, `capture M to __captured . __decode-captured $__captured`: an ordinary `Bind` onto a name-dispatched command. It inherited every surface behaviour, and the type system stood behind none of it:
  - **head resolution:** a handler named `__decode-captured` returning `42` made every captured `let` an `Int` the checker had typed `String`;
  - **scope:** the binder overwrote a user's `__captured`, stayed live after the `let`, and met the PATH-shadow check;
  - **arity:** a spread argument list slipped past static arity and panicked the builtin;
  - **copies:** the buffer was cloned twice on the hottest path.
- **A translation whose meaning the ambient session can change is not a translation**: the elaborated program means one thing to the checker and another to the shell that runs it.

## Decision

- The coercion is `Capture(M)` bound to a synthetic name and read by the primitive `Prim::Decode`. **It resolves no command.**
- The binder `%decode<n>` starts with `%`, outside the identifier alphabet, so no binding, handler or `within [handlers: …]` frame can write, shadow or intercept it, and no shadowing or PATH check can meet it.
- The primitive takes a value, not an argument list: no arity to get wrong, no spread. It takes over the captured buffer, so the coercion copies nothing.
- The user's own spelling of the same composite, `M | from-string`, still means whatever the session says `from-string` means: they wrote the name, so the name is theirs.
- **Suspension is the second coercion.** A function-typed right-hand side has its function tail `T` replaced by `return {T}` ([[internals/type-inference|type-inference]]), so `M to x. N` meets `M : F A` in the tree and no runtime rule boxes a function. It resolves no command and binds no name, so no session can reach it.
- **The split of a call is the third.** Where `M` returns a block, `M V` is `M to h. (force h) V` ([[design/types|types]]), and `h` is a synthetic name.
- The kernel/surface split stands in its strong form: **the operational semantics consults only explicit syntax, and every implicit surface behaviour is a typed elaboration into terms no session can change.**

## Rejected

- **Reserving the name** (forbidding `__decode-captured` as a binding or handler): not compositional. The meaning of an elaborated program would still depend on the ambient environment, merely one forbidden to exercise it; every future coercion would join the list; and a program would fail for naming something its author has no reason to know.
- **Vetting handler arms:** pins an arm's route, never the value type the coercion promises.

## Where

- `captured_string` (`core/src/typecheck/generate.rs`) is the one constructor of the first: a fresh name from `synthetic` bound to the capture and read by `Prim::Decode` (`core/src/ir.rs`, [[map/core/ir|ir]]).
- `suspended` (`core/src/typecheck/generate.rs`) is the second: it wraps a tail in `Return` of a thunk and introduces no binder.
- `run_returned` (`core/src/typecheck/generate/call.rs`) is the third.
- `synthetic` and `is_synthetic` (`core/src/ir.rs`) mint and recognise names no source can write; pinned by `synthetic_names_are_outside_the_identifier_alphabet` (`core/src/ir/tests.rs`).
- `docs/SPEC.md` §17.5 gives the capture rule.
