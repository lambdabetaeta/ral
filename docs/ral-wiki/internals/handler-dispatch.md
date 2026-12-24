---
verified_at_commit: 5eeb5c91c
verified_at_date: 2026-12-24
anchors: [HandlerStack, HandlerStack::lookup, HandlerLookup, HandlerStack::strip_matched, HandlerStack::restore_matched, dispatch_exec, render_handler_args, Frame::Unmask, Frame::abandon, WithinScope::parse, WithinUndo, assert_handler_edits_allowed]
---

# Handler dispatch: deep, self-masking, by frame

**Dispatch searches handler frames innermost-first, then hides the suffix from the matched frame through the innermost until the arm exits.** The discipline is [[design/effects-handlers|effects-handlers]]; the code is mapped in [[map/core/shell-state|shell-state]], [[map/core/evaluator|evaluator]] and [[map/core/exec|exec]].

**Frames and argv builtins have separate lifetimes.**

- The stack stores scoped `within` and host-installed persistent frames in installation order. The runtime supplies its argv builtins separately.
- `WithinScope::parse` builds the named and catch-all entries from the checked options; it decodes `env:` through `Value::read_env`. Naming either handler option installs a frame, even `handlers: [:]`. The `WithinUndo` in `Frame::Within` removes the frame when its scope ends.

**Lookup returns the arm and the size of the suffix to hide.** After [[design/name-resolution|value lookup]], `HandlerStack::lookup` finds whether the name has an argv builtin, then traverses frames backwards. It takes a named arm, or the frame's catch-all if there is no argv builtin. If it finds no arm it returns the argv builtin, or leaves the name to program lookup.

**A handler runs its thunk; an argv builtin calls its Rust body.**

- `render_handler_args` packs rendered strings into the argument list and prepends the name for a catch-all ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]). An argv builtin receives the original values.
- Handled names inform diagnostics; Σ and lexical bindings determine the head's type and argument gate.

**`Unmask` owns the hidden suffix, not the ambient state.** Dispatch installs the call's redirects, reserves a continuation slot, strips the suffix and pushes `Unmask` before entering the arm. The rest of the shell remains live ([[design/scoping|scoping]]); a worker born in the arm inherits the visible frames.

- Frames installed by the arm unwind before `Unmask`. Persistent edits are refused while an evaluator machine is running, so the surviving prefix is in place when `restore_matched` appends the hidden frames in order.
- The machine restores the suffix on every exit from the arm ([[internals/evaluator-machine#Capture and shell frames|shell frame cleanup]]).

See also [[design/effects-handlers|effects-handlers]], [[design/builtins|builtins]], [[map/core/shell-state|shell-state]], [[map/core/exec|exec]]; `docs/SPEC.md` §10.4–§10.6.
