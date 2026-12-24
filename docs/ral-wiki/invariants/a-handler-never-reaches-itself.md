# A handler never reaches itself

**A handler arm cannot reach its own frame or any frame nearer the call site.**

## Why

- Hiding the matched frame lets an arm call the same name to forward it without re-entering itself.
- Hiding nearer frames keeps handlers installed after the selected frame from intercepting the arm's commands.

## Where

- `HandlerStack::{lookup, strip_matched, restore_matched}` (`core/src/shell/runtime/handler.rs`); `Frame::Unmask` and `Frame::abandon` (`core/src/shell/evaluator/machine.rs`).
- Tests: `within-dispatch` (`tests/run/lang/within-dispatch.ral`), `masking_restores_the_suffix_in_handle_order` (`handler.rs`), and `panic_restores_the_matched_handler_suffix` (`machine.rs`).

## See also

[[design/effects-handlers|effects-handlers]], [[internals/handler-dispatch|handler-dispatch]], `docs/SPEC.md` §10.6.
