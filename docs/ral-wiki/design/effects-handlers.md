# Algebraic effects and handlers

**The nearest matching handler interprets an [[design/exec|exec]] operation; its arm masks the caller's inner frames and resumes implicitly by returning.**

`within [handlers: [:, name: $arm], handler: $fallback] { body }` installs a handler frame for the body's dynamic extent. Only unbound bare heads can reach an arm ([[design/name-resolution|name-resolution]]). The arm stands in for a command ([[invariants/a-handler-arm-has-its-positions-type|arm type]]); the dispatch is [[internals/handler-dispatch|handler-dispatch]] and the formal rules are `docs/SPEC.md` §10.

## Three restrictions

A frame's scope follows the algebraic handler equation: the nearest matching frame interprets the operation, and the arm runs outside that frame ([[related/handlers-of-algebraic-effects|handlers-of-algebraic-effects]]).

- **Deep.** The continuation runs under the caller's handler stack, so the matched frame is available for later operations in the body.
- **Self-masking.** The arm's own frame and the frames nearer the call are hidden. An arm can add frames of its own, but the caller's nearer frames cannot intercept its commands. An arm can forward `git` with `git ...$args` without reaching itself ([[invariants/a-handler-never-reaches-itself|a-handler-never-reaches-itself]]). The caller's ambient state remains in force so forwarded text arguments, including relative paths, retain their meaning ([[design/scoping|scoping]]).
- **Tail-resumptive.** An arm's return supplies the intercepted operation's result and the body continues once. There is no first-class `resume`.

An arm runs where the operation stands, under the grants and streams of that place, and a `try` between it and the `within` catches its failure. The scope itself is a change of `ψ` with no frame, which is why it costs nothing at the tail and passes a λ by ([[internals/evaluator-machine#The meaning|the three laws]]).

## Handlers are not frames of `K`

- The textbook machine has them there, since a handler has a return clause to run and a `k` to capture. A `within` has neither: its equation passes `κ` on as it is.
- `K` is not the whole continuation: a worker, a stage and a `fold-lines` callback begin with an empty one and still inherit handlers.
- A block does not capture `ψ.handlers`: `within` could not then intercept a command in a function defined elsewhere, which is what it is for.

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

The construct-by-signal table is in [[design/control-operators|control-operators]]; the mechanism is [[internals/cancellation|cancellation]].

See also [[design/scoping|scoping]], [[design/grant|grant]], [[design/builtins|builtins]].
