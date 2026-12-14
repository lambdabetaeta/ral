# Algebraic effects and handlers

**ral's handlers are the deep, self-masking, tail-resumptive fragment of algebraic-effect handlers over [[design/exec|exec]]: resumption is implicit and exactly-once, so no continuation is ever reified.**

`within [handlers: [:, name: $arm], handler: $fallback] { body }` pushes a handler frame for the body's dynamic extent; a host installs persistent frames from the rc. A handler reinterprets a command name at a bare head only: a lexical binding wins, and `^name` or a path head reaches the program directly ([[design/name-resolution|name-resolution]]). Each arm stands in for a command, so it receives the argument list and its result is the command's output ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]). Installation and lookup are in [[internals/handler-dispatch|handler-dispatch]]; the formal rules are `docs/SPEC.md` §9.

## Three axes

The semantics is fixed on each axis; the language has no shallow, non-masking or resuming variant.

- **Deep.** A frame persists across the body's whole extent, so every operation the body performs reaches it, not only the first. The handler stack is part of the dynamic context and is not consumed at first use.
- **Self-masking.** While an arm runs, its own frame is lifted from the stack: a same-name call inside the arm reaches the next outer handler or the program, never itself ([[invariants/a-handler-never-reaches-itself|a-handler-never-reaches-itself]]). Wrap-and-forward, `within [handlers: [:, git: { |args| my-git ...$args }]] { … }`, terminates for that reason.
  - Only the matched frame is lifted; nearer frames stay visible.
  - A named arm is found before any catch-all whatever their depth, so an outer named arm wins over a nearer catch-all, and that catch-all remains available while the named arm runs.
  - Self-masking is capability-set subtraction ([[related/system-c|system-c]]).
- **Tail-resumptive.** An arm receives the argument list (and, for the catch-all, the name) and completes as a command, forwards to an outer handler by calling the same name, or fails. Its value replaces the intercepted operation's result and the body continues: that substitution is the resumption. There is no first-class `resume`.

## Why no continuation is reified

- Zero-shot resumption is `fail`: an arm that fails aborts the body and is an ordinary failure ([[design/failure|failure]]).
- One-shot resumption in tail position is the substitution above. An arm cannot act after the body's remaining computation; a delimiter around the body (`try`, `guard`, a capture) does that.
- Multi-shot resumption is cut. The continuation of an exec carries the world: processes already started, bytes already written, files already changed. Resuming it twice would replay effects that cannot be replayed, the reason runs are not transactional either.
- A handler may change what a command writes, not what kind of thing it is. A value-returning, variable-arity command is a binding of fixed arity taking a list, `let f = { |xs| … }; f [a, b, c]` ([[design/capture|capture]]).

[[related/handlers-of-algebraic-effects|handlers-of-algebraic-effects]] sets this fragment beside the full calculus.

## Cancellation is a handled operation

Cancellation is one operation, `poll`, performed at every step and once per slice of a blocked wait; under a cancelled scope it raises a *stop* naming the scope that owns it. The delimiters with an opinion about it are its handlers:

- `try` interprets failure only; a stop and an `exit` pass it.
- A pipeline collector consumes the stops naming its stages, a run's top the stops that reach it, and each forwards the rest. A worker's base turns an in-session `cancelled` or `timed out` stop into the handle's error ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]).
- A `guard` cleanup shields `poll` for its extent, lifting what an outer scope would answer for, as self-masking does.
- `exit` and the host's stops are top-level effects no frame of the program interprets.

The argument and the construct-by-signal table are in [[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]] and [[design/control-operators|control-operators]]; the mechanism is [[internals/cancellation|cancellation]].

See also [[design/scoping|scoping]], [[design/grant|grant]], [[design/builtins|builtins]].
