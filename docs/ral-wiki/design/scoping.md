# Lexical scoping for data, dynamic scoping for authority

**Bindings are lexical and ambient state is dynamic; a handler arm retains the caller's ambient state but runs under an outer prefix of its handler stack.**

- **Data is lexical.** `let` bindings capture at definition and are immutable, so `let x = 1; { let x = 2 }; echo $x` prints `1`, and a closure observes the bindings in force where it was written. A closure keeps only the names its body mentions ([[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]).
- **Ambient state is dynamic.** The working directory, environment, grants, redirects, captures and audit trail come from the call site. `within` and `grant` scope parts of this state over a body's dynamic extent. Entering a handler arm changes handler visibility alone.

The duality matches the model to each. Data captured at definition is predictable, which buys equational reasoning and a safe `spawn`. Authority scoped to the call site lets a function defined in an unrestricted context be invoked inside a restricted block and respect the restriction without code changes.

A tail-recursive call inside a `within` or `grant` block stays under that scope across every tail landing.

## Each dynamic frame nests by its own algebra

- **Capabilities** nest by intersection: each layer narrows reachability ([[design/grant|grant]]).
- **Environment** overlays nest by shadowing: an inner `KEY: VAL` overrides the outer. The environment has no lexical copy; it is read through builtins (`!{env}[KEY]`), so an overlay is seen alike by `env`, `home`, `~`, child processes and `PATH` search ([[decisions/261005_ambient-reads-are-builtins|ambient-reads-are-builtins]]).
- **The working directory** is one state cell. `within [dir:]` is its local-state handler: it saves the cell, sets it, runs the body and restores it on every exit, and `cd` is the cell's set, so a `cd` inside moves only the innermost scope's copy. A plain block or function is not a handler: a `cd` in one persists past it. A scope that overrode only the read would break the state equations: a `cd` in its body would be invisible inside and surface after it.
- **Handlers** nest by nearest matching frame, with self-masking when an arm runs ([[design/effects-handlers|effects-handlers]]).

No shell writes its process's own working directory or environment; the cell and the overlay are the shell's own state ([[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).

## Module loading installs no caller bindings

`use` is the only language-level module loader. It is a parser keyword, lowered to a check-time link, and it returns the module's exports as a record for the caller to bind. No operation changes a checked unit's bindings at run time ([[design/modules|modules]]).

A scoping form's body is a thunk the form forces; its type is the body's, so no typing rule is specific to scoping ([[design/types|types]]).

See also [[design/exec|exec]] (dynamic scope is for authority over effects), [[design/cbpv|cbpv]], [[design/control-operators|control-operators]], [[internals/evaluator-machine|evaluator-machine]]. `docs/SPEC.md` §5, §10.
