# A handler never reaches itself

**For its body's extent a matched handler frame is lifted off the stack, so a same-name call inside it reaches the next outer handler or the OS, never itself.**

## Why

- Without the lift, the wrap-and-forward idiom `within [handlers: [:, git: { |args| my-git ...$args }]] { … }` would re-enter its own arm and diverge.
- Only the matched frame goes: nearer and outer frames for other names, and a catch-all in another frame, stay visible to the body.
- The frame comes back on every path out of the body: return, halt, and a panic unwinding through the machine.

## Where

- `HandlerStack::strip_matched` lifts the frame found by `HandlerStack::lookup`; `HandlerStack::restore_matched` reinserts it by handle order (`core/src/shell/runtime/handler.rs`).
- The machine holds the frame in `Frame::Unmask`, restored by its settle, unwind and abandon rules (`core/src/shell/evaluator/machine.rs`).
- Test: `handler_self_mask_survives_panic_mid_body` (`core/tests/integration/api/escapes.rs`).

## See also

[[design/effects-handlers|effects-handlers]], [[internals/handler-dispatch|handler-dispatch]], `docs/SPEC.md` §9.6.
