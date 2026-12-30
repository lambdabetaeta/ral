---
generated_at_commit: 752a7818d
generated_at_date: 2026-12-30
covers_paths: [core/src/engine.rs, core/src/engine/, core/src/protocol.rs, core/src/protocol/, core/src/carrier.rs, core/src/carrier/, core/src/shell/run/report.rs]
---

# Map: core / engine protocol

**A session engine speaks the same frame algebra in process and over a socket.** The laws are [[design/engine-protocol|engine-protocol]]; what crosses a process boundary, and its admission, is [[map/core/transport|transport]]; one run end to end is [[internals/a-run-end-to-end|a-run-end-to-end]].

## Engine

- `engine.rs` — `EngineDefinition { tag, runtime, boot, named_profile }` describes the compiled-in runtime, the fresh session's boot, which returns the host's ceiling as a `GrantStack`, and the grants that a child's profile may name. `Engine::boot` selects a definition by tag and stands the session under `house`, the ceiling of the engine's own machine; `Engine::make` handles `Origin::{Fresh, Child}`. `Scopes` opens each dispatch's scope within the host's, strikes it and ends the session; `surface` binds a `DispatchEventSender` to a dispatch id.
- `engine/probe.rs`, `engine/probe/fs.rs` — `Engine::probe` reads session state, including `Probe::RecordedGrants`; `fs.rs` reads the engine's filesystem relative to its cwd under its live grant.

## Frames

- `protocol.rs` — `Frame` and its payloads, including `Attach::{new, fresh}`, `EngineSpec::definition`, `Origin::{Fresh, Child}`, `FreshSession { cwd, ceiling, recorded, env, host_config, console }`, `Run`, `Event`, `Frame::Strike` and `Report`. `RecordedGrants::seal` consumes a `GrantStack`; `PROTOCOL_VERSION` stands in every frame ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).
- `protocol/probe.rs` — probe records, including `Grants::of` (written layers, `gpu_unheld`, `exec_spawn_only`), `fact::{WorkerRow, WorkerState}` and `process::domain::RetainedCgroupRow`. The vocabulary is `fact::Probe`; a path in a probe is the engine's own spelling, a `String`.
- `protocol/frame.rs` — a frame, the version, the length and a `Datum`: `encode`, `put`, `read_frame`, and `MAX_FRAME_LEN` (256 MiB). `FrameFailure::Version` is a frame of another version, which either end makes a `VersionMismatch`. A frame that is refused is reported by its typed `FrameFailure` alone, which names the place of the fault: a frame carries environments and program text, so its body is never written to disk.
- `protocol/channel.rs` — `channel::Stream` (the one way to read a socket: a shutdown through any clone ends the read), `channel::Channel`, whose `read_frame_at` tells of every silent wait, and `Liveness` ([[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]]).
- `Ending` (`fact/ending.rs`, [[design/endings|endings]]) encodes through `Datum` as a variant labelled by its tag, so a Unit outcome is `{"bare":"ok"}` among a frame's tokens.
- Every open payload is first-order: [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]].

## Carriers

- `carrier.rs` — `Transport` exposes the `ClientEndpoint`, `disconnect_cause`, and typed probes including `recorded_grants`. `ClientEndpoint` holds the `FirstFailure<Disconnect>` latch and the session host. `ProbeError::{Rejected, Unanswered}` distinguishes refusal from no answer, and `WaitError::{Disconnected, GivenUp}` an ended connection from an ended wait; `dispatch_to_report` runs `within` a scope, borrows `&mut dyn Host` for surface and enquiry callbacks, each given a scope, and yields `DispatchLoss::{NotSent, InFlight}` if no report arrives. `Stoppable` is a transport whose probes one scope stops. See `forbid_reentry` ([[invariants/an-enquiry-handler-never-reenters-its-transport|transport re-entry]]).
- `Disconnect` (`carrier.rs`) is `Refused(protocol::Fault)` or `Lost(ConnectionFailure)`; `ConnectionFailure::{Closed, Silent, Faulted}` lives in `fact/error/protocol.rs`.
- `carrier/identity.rs` — `IdentityTransport`, an in-process `Engine` behind a session lock, booted under a `SessionScope` and ended by `end`, whose `lay` puts another ceiling under the living shell; `IdentityHost<'a>` adapts the borrowed `Host` to the engine's `EnquiryHandler`.
- `carrier/socket/front.rs` — `SocketTransport::{adopt, attach, await_attached, end, watch_silence}`.
- `carrier/socket/line.rs` — `Line`, the state that the reader, the writer and every wait share: `heard`, `deliver`, `write_to`, `wait`, `ask`. A stop of a run's `within` goes as `Frame::Strike`. A `Request` dropped before its last event is given up.
- `carrier/socket/serve.rs` — `run_engine` adopts `ENGINE_FD` and calls `engine_session`; `Enquiries` is borrowed by one run and waits for an `Answer` or cancellation. `SETTLE_TIMEOUT` bounds teardown.
- `carrier/testkit.rs` (`cfg(test)`) — test engine definitions and attach fixtures. `IdentityTransport::inspect` and `test_access` (feature `test-util`) expose engine state to tests.

## Report

- `shell/run/report.rs` — `RunReport::into_report` projects endings and renders diagnostics. `Report::refused` records a refusal before evaluation; `Report::faulted` records a report failure with an unknown outcome ([[invariants/a-diagnostic-is-sent-rendered|a-diagnostic-is-sent-rendered]]).
