---
generated_at_commit: a31af0f9
generated_at_date: 2026-12-18
covers_paths: [core/src/engine.rs, core/src/engine/, core/src/protocol.rs, core/src/protocol/, core/src/carrier.rs, core/src/carrier/, core/src/shell/run/report.rs]
---

# Map: core / engine protocol

**One engine, one frame algebra and two carriers; this page points at `engine.rs`, `protocol.rs`, `carrier/` and `shell/run/report.rs`.** The laws are [[design/engine-protocol|engine-protocol]] and [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]; what crosses a process boundary, and its admission, is [[map/core/transport|transport]]; one run end to end is [[internals/a-run-end-to-end|a-run-end-to-end]].

## Engine

- `engine.rs` — `EngineInstaller { tag, runtime, recipe, narrow }` is a host's compiled-in recipe (`recipe` returning `Result<Option<Grant<Resolved>>, Error>`; only `tag` crosses `Attach`); `Engine` is one session's shell and runtime; `surface` stamps a dispatch's outlet into its surface sink; `Scopes` holds what stops an engine's runs, and `Scopes::apply` gives a `Control` frame its one meaning.
- `Engine::boot` is the one boot both carriers call: `resolve_installer` (protocol version, then tag), `installer.runtime`; then `Engine::make` (which `IdentityTransport::make` also calls), for `Origin::Recipe`: `Shell::fresh` with `recipe.console`, `seed_host_env`, `installer.recipe`, the env overlay, the installer's ceiling layer and the recipe's re-held ceiling installed, `ceiling_len` marked, and `recipe.under` opened, re-held and met above it; for `Origin::Child` `Shell::child_of` with `installer.narrow` and no recipe ([[decisions/260610_host-embedding-api|host-embedding-api]]).
- `engine/probe.rs`, `engine/probe/fs.rs` — `Engine::probe` answers one `Probe` off the shell (including `Probe::GrantStack`, sealing `Shell::recorded_grants()` into `SealedGrants`), rendering rows engine-side; `fs.rs` anchors a path spelling at the engine's cwd, with no sigil expanded, and walks the engine's own filesystem under the live grant.

## Frames

- `protocol.rs` — `Frame` and its payloads: `Attach { engine: EngineSpec, origin: Origin }` (`Attach::{new, recipe}`), `Origin::{Recipe, Child}`, `Recipe` (`cwd`, `env`, `grants`, `under: SealedGrants`, `config`, `console`), `Run`, `Program`, `Event`, `SessionEvent`, `WireError`, `Control`, `Report`, `Ran` and the wire `Ending`, each a `Datum` in the transport spelling, plus wire-policy and identity types `CapturePolicy`, `TitlePolicy`, `Marshalled` and `SealedGrants` (keeping `protocol` below `shell` and `marshal`, [[invariants/core-is-layered|core-is-layered]]). `PROTOCOL_VERSION` is checked at attach; a mismatch refuses ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).
- `protocol/probe.rs` — the row records a probe is answered in (reading `fact::{Owner, WorkerRow, WorkerState}` and `process::RemnantRow`). The vocabulary is `fact::Probe`; a path in a probe is the engine's own spelling, a `String`.
- `protocol/frame.rs` — length-prefixed frames, each body a `Datum` in the transport spelling: `encode`, `put`, `read_frame`, `FrameDump`, `FrameReadError`, and the `MAX_FRAME_LEN` (256 MiB) fuse, which the writer checks on the encoded body and the reader on the length prefix before allocating (`the_fuse_is_the_same_at_both_ends`).
- `protocol/channel.rs` — `WireStream`, `WireChannel` (framing from `protocol/frame.rs`), `poll_readable`, `set_write_deadline`, `write_or_sever` (the severance law), `Liveness`, and `HOST_SILENCE_DEADLINE` (six ping intervals) ([[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]]).
- `Ending` (`fact/ending.rs`, [[design/endings|endings]]) encodes through `Datum` as a variant labelled by its tag, so a Unit outcome is `{"variant":{"label":"ok","payload":null}}`.
- Every open payload is first-order: [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]].

## Carriers

- `carrier.rs` — `Transport`, the front-end side (typed probes decode through `Datum` and sever on a malformed answer, except that `grant_stack` returns `SealedGrants`, any first-order value until `SealedGrants::open` refuses malformed grants on the enforcing engine; `path_bytes` and `path_entries` take the engine's spelling); `Host` (`surface`, `enquire`); `Ends`, the state both carriers share (`Fatal<Severed>`, binding no host `ScopeNode`); `Severed` (`Refused`, `Closed`, `Silent`, `Faulted`; a `Datum`, which exarch's records embed as `RawDatum<Severed>`) and `ProbeError`, whose `Rejected` names the refused probe and its cause; `dispatch_to_report`, whose `DispatchLoss` tells a run never sent (`NotSent`) from one lost under way (`InFlight`); `ControlSender` (identity or wire route); `EventReceiver`; `Line`, the wire's write end; `forbid_reentry` ([[invariants/a-desk-never-reenters-its-transport|a-desk-never-reenters-its-transport]]).
- `carrier/identity.rs` — `IdentityTransport`, an in-process `Engine` behind a session lock; `IdentityDesk`; `boot` (from an `Attach`) and `make` (from an `Origin`); `end`, which answers how many workers outlived the grace.
- `carrier/wire/front.rs` — `WireTransport`: `adopt`, `attach`, `await_attached`, `end`, checking `severed()` before writing dispatches and probes alike, with a reader and a heartbeat thread.
- `carrier/wire/serve.rs` — the engine half: `run_engine` adopts `ENGINE_FD` and calls `engine_session` (read `Attach`, `restore_process_dirs`, `Engine::boot`, then the reader loop on a worker-fed `Dispatch`); `WireDesk` parks an enquiry until its `Answer`; `SETTLE_TIMEOUT` bounds teardown, and `engine_session`'s `silence` and `write_stall` bound a quiet front-end.
- `carrier/testkit.rs` (`cfg(test)`) — core's own test engines, booted as every engine is. `IdentityTransport::inspect` and `test_access` (feature `test-util`) are the reach tests have into engine state ([[decisions/260909_pub-crate-by-default|pub-crate-by-default]]).

## Report

- `shell/run/report.rs` — `RunReport::into_report` projects a run's `End` onto the wire `Report`: it makes a value first-order or a typed error, renders the ending once, and maps a caught panic to `Panic`; `Report::refused` and `Report::faulted` are the two nothing-ran forms ([[invariants/a-diagnostic-crosses-the-wire-rendered|a-diagnostic-crosses-the-wire-rendered]]).
