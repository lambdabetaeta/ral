# A diagnostic is sent rendered

**Every parse, type and runtime diagnostic is rendered in core against its source before it crosses the protocol; a host receives text.**

A `Report::Static` carries `rendered`, prefix, code, caret and hint included, a `Report::Ran` carries the ending's `rendered` beside its typed ending, and the host prints the text and exits on `Report::code`. No host classifies a failure to draw it, and no live error or source span crosses.

## Why

- A diagnostic that travels as a sentence has already lost its caret, code, label and hint: the report is the diagnostic and the string is only how it travels.
- The engine renders diagnostics before handing them to the host, while it still has the source registry, so every front-end prints the same text. The root text stays registered even when checking fails, so a rejection can always be drawn against it.

## Where

- `RunReport::into_report` renders both arms (`core/src/shell/run/report.rs`); the protocol shape is `Report::Static { rendered, trail }` (`core/src/protocol.rs`).
- `Rejection` and the `ariadne` drawer (`core/src/diagnostic.rs`); the root is registered before it is compiled (`compile_run`, `core/src/shell/run.rs`).

## See also

[[map/core/diagnostics|diagnostics]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[internals/a-run-end-to-end|a-run-end-to-end]].
