---
verified_at_commit: 8bf3ec042
verified_at_date: 2027-01-01
anchors: [HandlerFrame, HandlerLookup, Shell::lookup_handler, dispatch_exec, render_handler_args, WithinScope::parse, Shell::session_ambient]
---

# Handler dispatch: deep, self-masking, by frame

**Dispatch searches the handler frames innermost-first, then runs the arm with only those outside the one that matched.** The discipline is [[design/effects-handlers|effects-handlers]]; the code is mapped in [[map/core/shell-state|shell-state]], [[map/core/evaluator|evaluator]] and [[map/core/exec|exec]].

**Frames and argv builtins have separate lifetimes.**

- `ψ.handlers` holds the frames, innermost last, both scoped `within` frames and host-installed persistent ones. The runtime's `BuiltinTable` holds the argv builtins.
- `WithinScope::parse` builds the named and catch-all entries from the checked options; it decodes `env:` through `Value::read_env`. Naming either handler option installs a frame, even `handlers: [:]`. `within` lays the frame on `ψ`.

**Lookup returns the arm and the handlers outside it.** After [[design/name-resolution|value lookup]], `Shell::lookup_handler` finds whether the name has an argv builtin, then traverses frames backwards. It takes a named arm, or the frame's catch-all if there is no argv builtin. If it finds no arm it returns the argv builtin, or leaves the name to program lookup.

**A handler runs its thunk; an argv builtin calls its Rust body.**

- `render_handler_args` packs rendered strings into the argument list and prepends the name for a catch-all ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]). An argv builtin receives the original values.
- Handled names inform diagnostics; Σ and lexical bindings determine the head's type and argument gate.

**Masking is a change of `ψ`, and no other state.** Where the call has redirects, dispatch asks room for theirs and the arguments before it opens a file; it installs them and enters the arm with `ψ.handlers` set to the frames outside the matched one. Nothing is hidden that needs restoring: the caller's `ψ` comes back with the frame beneath ([[internals/evaluator-machine#The meaning|the meaning]]). The rest stays as at the call ([[design/scoping|scoping]]), and a worker born in the arm inherits the visible frames.

- Frames installed by the arm are in its own `ψ`, and end with it.
- A host's persistent edits are refused while a machine runs ([[map/core/shell-state|shell-state]]).

See also [[design/effects-handlers|effects-handlers]], [[design/builtins|builtins]], [[map/core/shell-state|shell-state]], [[map/core/exec|exec]]; `docs/SPEC.md` §10.4–§10.6.
