# Control flow is library; nine operators are syntax

**Nine forms are syntax because each needs the machine or a worker across an operand's extent, or for `use` linking at check time; all other control flow is library code.** Eight scope a runtime extent: `within`, `grant`, `try`, `exits`, `guard`, `audit`, `spawn` and `gather`. `use` links a module while checking. Hindley–Milner typing is no criterion: `try`, `guard` and `gather` have ordinary types.

- `try` intercepts errors and passes the error record to its handler.
- `exits` is `try` narrowed to one cause: a status that it lists, handed over as an `Int` ([[design/failure|failure]]). A function over `try` would answer alike, but each failure that it raised again would lose its cause, place and advice.
- `guard ACQUIRE BODY RELEASE` shields acquisition, installs release before the body's first poll, then releases with the resource and the body's ending. Release observes that ending but cannot consume it; its own halt pre-empts it. Acquisition belongs to the operator: bound by a `let` before the `guard`, a cancellation between the two leaks the resource.
- `within`, `grant` and `audit` scope handlers and context, capabilities and observation ownership, persisting across tail calls.
- `within` and `grant` need no frame, but a `dir:` to put back: they set `ψ` for a body, which only the machine can do without a nested run ([[internals/evaluator-machine#The meaning|the meaning]]).
- `spawn` runs a block on an owned worker. Its optional title is a syntactic operand, not a function's optional argument ([[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]).
- `gather` owns the births under its body's extent: join on return, cancel and drain on halt ([[decisions/261020_gather|gather]]).
- `use` links a written path under Σ during checking; the linked body runs when evaluated.

**Functions over thunks remain functions.** The list combinators, `retry`, `attempt`, `tolerate`, `passes`, `par` and `with-temp-*` are prelude code; none needs a frame of its own. Recursing through `map` uses the caller's machine. Of the [[design/builtins|builtins]], only `fold-lines` and host builtins can apply a callback in a nested machine. Such a call loses tail position and has bounded nesting depth, so it cannot implement a runtime-extent operator.

**`gather` cannot be written over `guard`, because a release sees only what was bound when it was installed.** ral has no mutable cell, so a worker born later reaches a release only through a frame of its own.

- `par`'s live set is a sliding window threaded through the scheduler's accumulator; every birth and every settle changes it.
- A frame per birth puts the scheduler's recursive call out of tail position, so nesting depth grows with the item count.
- A *brood* has a lexical lifetime and a membership that grows at run time: a scoped mutable cell specialised to handles. One `gather` frame holds it, and the scheduler recurses in tail position beneath it ([[related/structured-concurrency|structured-concurrency]]).

Capture `!{…}` and redirection scope a frame too, but they belong to command and block notation, not to the named forms. `if` and `case` are syntax because their alternatives are syntax, not one ordinary value ([[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]]); `?` elaborates to nested `try`.

## Which construct consumes which signal

A halt is a failure (`fail`, a nonzero status), an `exit n`, or a stop naming the scope that owns it ([[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]]). A panic is a defect: it passes every row and unwinds to the machine's base.

| construct | failure | `exit` | stop |
|---|---|---|---|
| `try`, `?`, `attempt`, `retry` | consumes | passes | passes |
| `exits`, `tolerate`, `passes` | consumes a listed status, passes any other untouched | passes | passes |
| `audit` | consumes into an `` `err `` outcome | passes, trail dropped | passes, trail dropped |
| `guard` | runs release shielded, then passes | same | same |
| capture `!{…}` | passes, noting the bytes it discarded | passes | passes |
| `within`, `grant`, redirect | pass; a `dir:` is put back, a staged write dropped | same | same |
| `gather` | cancels and drains its children, passes | same | same |
| pipeline collector | folds into its verdict | tears the siblings down, folds | naming one of its stages: consumes; foreign: tears the siblings down, folds |
| `await`, `race` | re-raises | re-raises | a cancel or timeout struck in the session: the awaiter's failure; any other stop: re-raises |
| `poll` | `` `err `` record | `` `exited `` status | `` `err `` for the converted stop, otherwise `` `stopped `` cause |
| the top of a run | `Err` ending | `Exited` ending | `Stopped` ending |

- A `guard` release that halts replaces the halt it ran under; one that returns restores it.
- A worker's base performs the conversion `await` raises and `poll` reads; it consumes any `cancelled` or `timed out` stop not owned by the session root ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]).
- `exit` is consumed by nothing but the host. A stop in force at the step before an `exit` wins, because the poll fires first. A worker's `exit` reaches the run that awaits the worker and no further.

See also [[design/failure|failure]], [[design/endings|endings]], [[design/scoping|scoping]], [[design/effects-handlers|effects-handlers]], [[design/grant|grant]], [[design/audit|audit]]; `docs/SPEC.md` §3.7, §8.
