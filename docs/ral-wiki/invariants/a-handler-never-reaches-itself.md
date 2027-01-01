# A handler never reaches itself

**A handler arm cannot reach its own frame or any frame nearer the call site.**

## Why

- Without the matched frame, an arm can call the same name to forward it without re-entering itself.
- Without the nearer frames, handlers installed after the selected one cannot intercept the arm's commands.

## Where

- By construction: `Shell::lookup_handler` (`core/src/shell/runtime/state/scope.rs`) returns the arm with the handlers outside it, and the arm's `ψ` holds those alone, so nothing is hidden and nothing restored ([[internals/handler-dispatch|handler-dispatch]]).
- Tests: `within-dispatch` (`tests/run/lang/within-dispatch.ral`) and `handler_self_mask_survives_panic_mid_body` (`core/tests/integration/api/session.rs`).

## See also

[[design/effects-handlers|effects-handlers]], [[internals/handler-dispatch|handler-dispatch]], `docs/SPEC.md` §10.6.
