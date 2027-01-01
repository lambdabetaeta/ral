# Only the opener closes a trail

**The delimiter that installed a trail drains and closes it on every exit, panics included; a nested delimiter reads back only its own suffix and leaves the trail open.**

## Why

Observations land flat in whichever trail is open, so an inner delimiter's entries stay visible to every outer one. If a nested `audit { }` closed the trail it merely found open, its caller's observations would be lost; if an opener skipped its close, the trail would stay open for the rest of the session, retaining every later observation and making every pipeline stage inherit a collection policy. See [[design/audit|audit]].

## Where

- `Audit::open` returns a `TrailScope` that records whether it installed the trail; `Audit::close` consumes it. The scope is neither `Clone` nor `Copy`, so a scope closes at most once (`core/src/shell/runtime/audit.rs`).
- `audit { }` closes through `Frame::Audit` on a value or a break; on a panic `Machine::run` closes a trail opened since it began (`core/src/shell/evaluator/machine.rs`).
- A dispatch that asks for a trail holds its scope in `Shell::run_here`, outside the `catch_unwind` its panic escapes through, because the panic checkpoint does not cover the audit state (`core/src/shell/run.rs`).
- Pinned by `nested_close_reads_suffix_and_leaves_trail_open` (`core/src/shell/runtime/audit.rs`), `a_panicking_audit_body_still_closes_the_trail` (`core/src/shell/evaluator/scope.rs`) and `a_panicked_dispatch_reports_panic_and_leaves_the_next_trail_empty` (`core/src/shell/run/tests.rs`).

## See also

[[design/audit|audit]], [[internals/a-run-end-to-end|a run, end to end]]
