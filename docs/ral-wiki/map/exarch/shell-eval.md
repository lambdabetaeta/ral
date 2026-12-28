---
generated_at_commit: 52a96475a
generated_at_date: 2026-12-25
covers_paths: [exarch/src/shell_eval.rs, exarch/src/shell_eval/clip.rs, exarch/src/shell_eval/clip/, exarch/src/shell_eval/report.rs, exarch/src/shell_eval/report/, exarch/src/shell_eval/surface.rs, exarch/src/shell_eval/tests.rs]
---

# Map: exarch / shell eval

**`run_shell` turns one tool call into one engine run; `report.rs` renders its report for the model and `surface.rs` decodes what the run surfaces.** The run itself is core's ([[internals/a-run-end-to-end|a-run-end-to-end]]); the builtins are on [[map/exarch/builtins|builtins]].

## `shell_eval.rs`

- `run_shell` builds a captured `Run` and calls `dispatch_to_report` with the engine transport, `&mut dyn Host` and the exchange scope. It returns `Report` or `DispatchLoss` ([[map/core/engine-protocol|engine-protocol]]). `clip.rs` cuts what the model reads and names the file that keeps the rest ([[internals/output-capture-and-detachment|output-capture-and-detachment]]).
- Run fields exarch sets: `wall` (`timeout_secs`), `cleanup_grace` (2 s), `worker_cap` (`LIVE_WORKER_CAP`, 64), `worker_title: TitlePolicy::Required`, and `trail: Some(CapturePolicy::Off)`; the surface already carries every observation. The run holds no terminal and reads an empty stdin.
- Session grants are boot inputs, not `Run` fields ([[map/exarch/policy|policy]], [[design/engine-protocol|engine protocol]]). Core lays `FreshSession::env` on the shell before `boot::boot_engine`, which takes the scratch directory from it and resolves the root's ceiling in it.
- `arm_session_ledgers` is the one site of ledger policy, called from `boot::boot_engine`: `BINDING_IDLE_CALLS` (256, [[internals/binding-leases|binding-leases]]), `LARGE_BINDING_BYTES` (1 MiB) and `SETTLED_WORKER_RETENTION` (256 ral calls, the figure `BINDING_IDLE_CALLS` shares). The worker lifecycle is [[internals/workers|workers]].
- `ToolResult` is the model's sections, `ral_value_to_text` renders the `VALUE` section with `VALUE_PRINT_PARAMS`, and `user_json` is the JSON of a headless `reply`: core's writer in `JsonDialect::Conventional`, a variant keyed by its label and bytes in base64.
- `PRELUDE` is the baked prelude both carriers boot with.

## `report.rs`

- `tool_result(ran, births, audit, workers, timeout_secs)` is the model-facing ending of a run that reached evaluation (after a timeout it advises to run the call anew only where no act stands); `render` composes the stderr suffix in one order: the engine's rendering, the exit, timeout or panic tip, the audit, then the orphaned-worker sentence (`orphan_note`, at most `NAMED` survivors, the rest counted). A value without a note adds nothing; after a note only the orphan sentence follows. Its exit byte is `Ending::code()` ([[design/endings|endings]]).
- `rejection` renders a static refusal; `fault` renders a faulted report. `record_trail` replays check-time observations through `&mut dyn Host`.
- A timed-out call keeps its effects and bindings ([[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]]); the tip says so and names the remedy.
- `clip.rs`: the head and tail cut shared by `rejection`, `fault` and `agent::digest`.
- `Agent::ral` supplies the report renderer with the audit and worker births from `Dispatch::finish` ([[map/exarch/tools|tools]]).

## `surface.rs`

- `decode_surface` is the one decoder both delivery regimes share: the live drain (`SurfaceApplier`, a `Host` whose `enquire` answers `no_enquiry_handler()`) and the deferred batch (`deferred`). Each class is a variant with its own label, so arm order carries no meaning.
- Arms and where each decodes: an observation through `Observation::from_surface`, then `Change::of` or `DrawnObservation::of` (`card/change.rs`, `card/observation.rs`); an edit through `value_to_edit`; a loaded skill through `value_to_skill`; a `Notice`; a card through `value_to_card` (`card/decode.rs`); a worker's completion through `DoneEvent::from_surface`. `Decoded::Landed` is an observation the host keeps off the rail; a value of no class is a card of its printing, so nothing surfaced is dropped.
- No pin arm: `exarch-pins` is answered by the enquiry handler ([[design/pins|pins]]).
- `SurfaceApplier` writes foreground records and collects worker births in its `HashSet`; `deferred` collects a `Vec<SideRow>` and the last completion for `SurfacePoster` ([[map/exarch/agent|agent]]). Observation cards are built in [[map/exarch/cards|cards]] and grouping is the view fold's ([[map/exarch/frontend|frontend]]).
- `vet` and `admit` for the completion are in `agent/arrival.rs` ([[map/exarch/agent|agent]]).
- Core reports each operation and exarch gives it its appearance ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]); redirect observations are always the model's own I/O ([[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]]); every exempt call site in core is typed ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]).
