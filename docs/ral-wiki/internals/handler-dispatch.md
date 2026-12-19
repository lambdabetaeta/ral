---
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [HandlerStack, HandlerStack::lookup, HandlerLookup, HandlerStack::over, split_builtins, HandlerStack::strip_matched, HandlerStack::restore_matched, dispatch_exec, render_handler_args, Frame::Unmask, WithinScope::parse, WithinUndo]
---

# Handler dispatch: deep, self-masking, by frame

**A bare head not bound in the environment reaches a handler stack searched per name innermost-first, then argv builtins, then catch-alls, and the matched frame is lifted off for its body's extent so a handler never reaches itself.** [[design/effects-handlers|The effects design]] argues the discipline; this page is the mechanism, in `HandlerStack` (`shell/runtime/handler.rs`) and the dispatch in `shell/exec/resolve.rs` and `shell/evaluator/machine.rs`.

**The stack is what a head reaches when the environment does not hold the name.** Resolution is environment, then handlers, then external program ([[design/name-resolution|name-resolution]]). `^name` and a path head skip the environment and the stack alike.

**The stack has two layers.**

- Above are scoped frames pushed by `within` and persistent frames installed by the host between units from the rc's or a manifest's `handlers:` map. A program never installs or removes a persistent frame.
- The runtime supplies the argv builtins (`echo` and host-installed rows). Stack mutation acts only on handler frames.
- `detach` is a native value reached before this stack, so no handler intercepts it, and its program lookup bypasses the stack as `^program` does.
- A receiving shell installs argv builtins from its own runtime; the wire carries only the handler frames and their captures.

**Lookup is per-name first, catch-all last.** `HandlerStack::lookup(name)` scans frames innermost-first for a named entry, checks the argv builtins, then scans frames innermost-first for a catch-all (`handler:`). The result is `HandlerLookup::Frame` with the matched entry and its depth, or `HandlerLookup::ArgvBuiltin`.

**A handler runs its thunk; an argv builtin calls its Rust body.**

- A user arm runs under the convention its position fixes: a per-name entry takes one parameter, the argument list; a catch-all takes the name and the list. `render_handler_args` renders every argument through the total `to-string` as it packs the list, so an arm consumes what an exec call would ([[design/exec|exec]]). The type is [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]].
- An argv builtin receives the original argument values. A forwarding handler reaches it if no other named handler matches.
- `WithinScope::parse` builds per-name entries from the checked `handlers:` map and takes `handler:` as checked. Naming either option installs a frame, even for `handlers: [:]`; naming neither leaves the stack alone.
- The checker imports handled names for diagnostics alone; Σ and lexical bindings determine the head's type and argument gate.

**Self-masking is a strip-and-restore of one frame** ([[invariants/a-handler-never-reaches-itself|a-handler-never-reaches-itself]]). For the dynamic extent of the matched arm's body, `strip_matched(depth)` lifts only that frame off the stack and the machine holds it in a `Frame::Unmask`, so the restore is a continuation frame run on the returning, halting and abandon paths alike.

- Frames newer or older than it stay in place, so outer handlers for other names remain visible, and a same-name call inside the body reaches the next outer handler or the program.
- `restore_matched` reinserts the frame at the position the monotonically allocated `FrameHandle` fixes, even if the body pushed frames of its own.
- This is what makes `within [handlers: [:, git: { |args| my-git ...$args }]] { … }` terminate rather than diverge.

**Deep** means the frame persists across the body's whole extent, re-reached by each successive operation: the stack lives in the dynamic environment and is not consumed at first use. `WithinScope::enter` pushes the frame and its `WithinUndo` rides in a `Frame::Within`. At an IPC boundary a deserialised stack is rebuilt with fresh handles, since the wire does not carry them.

See also [[design/effects-handlers|effects-handlers]], [[design/builtins|builtins]], [[map/core/shell-state|shell-state]], [[map/core/exec|exec]]; `docs/SPEC.md` §9.4–§9.6.
