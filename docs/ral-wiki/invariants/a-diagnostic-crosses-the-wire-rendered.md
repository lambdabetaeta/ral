# A diagnostic crosses the wire rendered

**Every parse, type and runtime diagnostic is rendered in core against its source before it crosses the protocol; a host receives text and a status.**

A `Report::Static` carries `rendered` and `status` (prefix, code, caret and hint included, status 2 for a parse failure and 1 for a type failure), a `Report::Ran` carries the ending's `rendered` beside its typed ending, and the host prints the text and exits on the status. No host classifies a failure to draw it, and no live error or source span crosses.

## Why

- A diagnostic that travels as a sentence has already lost its caret, code, label and hint: the report is the diagnostic and the string is only how it travels.
- Rendering at the engine's seam is the last point at which its source registry is in hand, so every front-end prints the same text and none can drift. The root text stays registered even when checking fails, so a rejection can always be drawn against it.

## Where

- `RunReport::into_report` renders both arms (`core/src/shell/run/report.rs`); the wire shape is `Report::Static { rendered, status, trail }` (`core/src/protocol.rs`, `core/src/protocol/json.rs`).
- `Rejection` and the `ariadne` drawer (`core/src/diagnostic.rs`); the root is registered before it is compiled (`compile_run`, `core/src/shell/run.rs`).

## See also

[[map/core/diagnostics|diagnostics]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[internals/a-run-end-to-end|a-run-end-to-end]].
