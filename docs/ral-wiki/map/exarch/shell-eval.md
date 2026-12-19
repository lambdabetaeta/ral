---
generated_at_commit: 3c7f7ba7b
generated_at_date: 2026-12-19
covers_paths: [exarch/src/shell_eval.rs, exarch/src/shell_eval/clip.rs, exarch/src/shell_eval/clip/, exarch/src/shell_eval/report.rs, exarch/src/shell_eval/report/, exarch/src/shell_eval/surface.rs, exarch/src/shell_eval/tests.rs]
---

# Map: exarch / shell eval

**`run_shell` turns one tool call into one engine run; `report.rs` renders its report for the model and `surface.rs` decodes what the run surfaces.** The run itself is core's ([[internals/a-run-end-to-end|a-run-end-to-end]], [[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]); the builtins are on [[map/exarch/builtins|builtins]].

## `shell_eval.rs`

- `run_shell(transport, source, cmd, timeout_secs, host, within)` builds a captured `Run` and returns the terminal `Report`, or a `DispatchLoss` telling an engine gone before the run was sent from one lost while it ran. It dispatches through `ral_core::carrier::dispatch_to_report` against the agent's engine transport, in-process or wire ([[map/core/engine-protocol|engine-protocol]]). `within` is the exchange scope: a cancelled exchange starts no dispatch ([[internals/cancellation|cancellation]]).
- Run fields exarch sets: `wall` (`timeout_secs`), `cleanup_grace` (2 s), `worker_cap` (`LIVE_WORKER_CAP`, 64), `worker_title: TitlePolicy::Required`, and `trail: Some(CapturePolicy::Off)`; the surface already carries every observation. The run holds no terminal and reads an empty stdin.
- The session layers are not on the request: the fresh-session `Attach` carries them and the engine installs them once at boot ([[map/exarch/policy|policy]]). The scratch environment rides the same `Attach` (`Scratch::env`, built by `app.rs`'s `env_under`) and `boot::boot_engine` seats it.
- `arm_session_ledgers` is the one site of ledger policy, called from `boot::boot_engine`: `BINDING_IDLE_CALLS` (256, [[internals/binding-leases|binding-leases]]), `LARGE_BINDING_BYTES` (1 MiB) and `SETTLED_WORKER_RETENTION` (256 ral calls, the figure `BINDING_IDLE_CALLS` shares). The worker lifecycle is [[internals/workers|workers]].
- `deferred_sink(address, generation)` is the sink a `spawn` worker's batches arrive on, posted as `Input::Surface` through the agent's address; an old generation's batches are declined ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]).
- `ToolResult` is the model's sections, `ral_value_to_text` renders the `VALUE` section with `VALUE_PRINT_PARAMS`, and `user_json` is the JSON of a headless `reply`: core's writer in `JsonDialect::Conventional`, a variant keyed by its label and bytes in base64.
- `PRELUDE` is the baked prelude both carriers boot with.

## `report.rs`

- `tool_result(ran, births, audit, workers, timeout_secs)` is the model-facing ending of a run that reached evaluation; `render` composes the stderr suffix in one order: the engine's rendering, the exit, timeout or panic tip, the audit, then the orphaned-worker sentence (`orphan_note`, at most `NAMED` survivors, the rest counted). Its exit byte is `Ending::code()` ([[design/endings|endings]]).
- `rejection` and `fault` word the two calls that never produced a `Ran`: refused before evaluation, or report lost. `record_trail` replays a report's check-time observations onto the surface.
- A timed-out call keeps its effects and bindings ([[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]]); the tip says so and names the remedy.
- The audit string is rendered by the enquiry handler (`Call::audit`, [[map/exarch/tools|tools]]).
- `clip.rs`: the head and tail cut shared by `rejection`, `fault` and `agent::digest`.
- `Agent::ral` (`agent/shell.rs`) lends the body, builds the `RunHost`, calls `run_shell`, then renders through this file ([[map/exarch/agent|agent]]).

## `surface.rs`

- `decode_surface` is the one decoder both delivery regimes share: the live drain (`SurfaceApplier`, a `Host` whose `enquire` answers `no_enquiry_handler()`) and the deferred batch (`replay`). Each class is a variant with its own label, so arm order carries no meaning.
- Arms and where each decodes: an observation through `Observation::from_surface`, then `Change::of` or `Landed::of` (`card/change.rs`, `card/observation.rs`); an edit through `value_to_edit`; a `Notice`; a card through `value_to_card` (`card/decode.rs`); a worker's completion through `value_to_done` (`card/done.rs`). `Decoded::Landed` is an observation the host keeps off the rail; `Decoded::Unknown` records a `Forensic::SystemNote` naming the dropped shape.
- No pin arm: `exarch-pins` is answered by the enquiry handler ([[design/pins|pins]]).
- `record` writes one `Display` per surface, as raw facts in arrival order; the card for an observation is built where it is drawn (`observation_card`, [[map/exarch/cards|cards]]), and grouping is the view fold's (`record/view.rs`, [[map/exarch/frontend|frontend]]; `tui/group.rs`, [[map/exarch/tui|tui]]).
- Admission of a `done` is [[design/endings|endings]]'s: `Agent::admit` (`agent/arrival.rs`) probes once and admits the card and wake-up only for a present unclaimed worker.
- Core reports each operation and exarch gives it its appearance ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]); redirect observations are always the model's own I/O ([[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]]); every exempt call site in core is typed ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]).
