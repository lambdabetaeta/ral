---
generated_at_commit: 9d8a10b1e
generated_at_date: 2026-12-19
covers_paths: [core/src/error.rs, core/src/fact/error.rs, core/src/fact/error/, core/src/source.rs, core/src/diagnostic.rs, core/src/syntax/report.rs]
---

# Map: core / diagnostics

**Every failure is one typed `Error` located by byte spans and rendered at the seam.** Parse, type and runtime failures each build a `Report` against the source they came from; hosts receive rendered text and a status ([[invariants/a-diagnostic-crosses-the-wire-rendered|a-diagnostic-crosses-the-wire-rendered]]).

- `source.rs` — `Span` (half-open byte range) and `FileId`; `Spanned<T>`; `Source`, `SourceOrigin` (`File` or `Virtual`) and `SourceFile` (UTF-8 by construction, native path in `Datum`); `SourceDb`, the session's append-only registry of every loaded source, which resolves a span at render time; `CallSite` (script name, line, column); `normalize_source_text`.
- `error.rs` — `Error { reason, provenance, hints, witness, context, unwound }`, `Place::{Live, Resolved}`, `Provenance { name, place }`, `FrameName`, `Unwound`. `Error::new` takes a typed `Reason`; `with_hint` appends and `with_context` prepends; `Place::leaving` resolves non-inherited spans for both provenance and witness. Provenance is claimed by `locate` in `shell/runtime/flow.rs` ([[map/core/shell-state|shell-state]]); the shape is [[decisions/261105_the-error-record|the-error-record]].
- `fact/error.rs`, `fact/error/` — the shared `Reason` and its closed payload families (`decode`, `denial`, `evaluation`, `host`, `invalid`, `invariant`, `io`, `launch`, `protocol`, `shared`, `state`), with core-only payloads narrowed to `pub(crate) use` under `internal`; `host.rs` defines the open `HostCause` trait and `HostFailure { host, message, advice }` carrier ([[invariants/core-names-no-host|core-names-no-host]]). `ErrorFact` holds `frame`, `reason`, `site` and optional `WitnessSite` (`Line(Count) | At(CallSite)`), projected to the four-field `ErrorRecord` via `ErrorFact::record` / `ErrorFact::describe`; advice is composed at render time. `Located<C>` records the path to a failure as `Projection::{Field, Index, Payload}`; `InvalidFailure::detail` uses the wire key `located`.
- `fact/error/launch.rs` — launch failures; `MembershipStep::EnterScope` names a jail's failed Landlock entry.
- `diagnostic.rs` — `Report` (code, message, primary `Label`, optional secondary, hint) and `Rejection`, a compile failure's reports with their `Source` and exit status. `Report::render(&Source)` is the single `ariadne` call, indexed by byte.
- `syntax/report.rs` — `ParseError::report`; lexer codes `L000x` come from `LexErrorKind::headline`, parser codes are `P000x`.
- Builders for the other failures sit beside the code they report on: `TypeError::report` and `TypeErrorKind::render_label` in `typecheck/explain.rs` ([[map/core/typecheck|typecheck]]); `Error::render`, `compact`, `plain` and `render_spanless` in `shell/runtime/error.rs`, with `ExitHints` in `shell/runtime/exit_hints.rs` ([[map/core/shell-state|shell-state]]); `CompileError`, `UseRefusal` and its `U0001`–`U0005` reports in `compile.rs` and `LoadError` (`Compile | Run`) in `shell/load.rs` ([[map/core|core]]); `StaticDiagnostics` for a run refused before evaluation in `shell/run.rs`.
- The colour gate is `io/terminal.rs` (`stderr_color`, `ui_color`, `TerminalState::seat`, seated once by the front end) over the escape vocabulary in `io/ansi.rs` ([[map/core/io|io]]).
- The shell's own output never panics on a hung-up terminal: `outln!`, `err!` and `errln!` in `io/terminal/stderr.rs` drop a failed write, and `clippy.toml` bans `println!` and `eprintln!`. `dbg_trace!` goes through them and exists only in debug builds ([[invariants/tracing-is-build-gated|tracing-is-build-gated]]).
