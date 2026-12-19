---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [Shell::run, RunRequest, RunReport, Mooring, IoLoan, SurfaceSink, EventSink, SessionState, LocalState]
---

# A run is one synchronous call; hosts supply policy and own their concurrency

**A run is one synchronous call into core with one host-facing entry: hosts supply policy in the request, core materialises the resources, and the host owns its concurrency.**

## Context

- Hosts differ only in policy: byte regime, wall, capability ceiling, lifecycle. Two top-level evaluators driving one persistent `Shell` diverge on more than policy, and the divergence is a bug: swapping the foreground cancel scope for one run kills background workers.
- A host that decides a run is over when its event channel disconnects hangs: the surface sink holds a clone of the sender, a session worker inherits it, and a worker that never ends (a server, a watch) keeps the channel open after the run is done.
- The fault is the completion signal, not the surface: any design in which a run's end waits for every event sender to drop hangs as soon as an agent starts a long-lived worker.

## Decision

- **One entry.** `Shell::run(RunRequest) -> RunReport` is the only host-facing entry for a program. A run is over when the call returns. The phrase-level evaluator behind it is crate-private; a host builtin applies a value through the public `evaluator::apply` under the mooring of the run that called it.
- **Policy crosses, resources stay.** The `RunRequest` is the protocol's `Run` (serialisable policy: program, byte regime, wall, grace, worker limits, terminal request, trail) plus the live handles a wire cannot carry (surface sink, deferred sink, enquiry handler). Core builds the `Sink`, `Source`, guards, buffers and scopes from it. `RunReport` is `Static` (never reached evaluation), `Checked`, or `Ran` with an ending, captured bytes and the trail. A second vocabulary is allowed only where it enforces a different invariant; a type that mirrors the request or the report is deleted.
- **State is partitioned by lifetime.** `env` and `context` cross evaluation boundaries and are what a run checkpoints, with the binding ledger that annotates `env`; `SessionState` holds exactly what outlives a run, the worker roster and binding ledger included; `LocalState` is this thread's own: audit, cradle, machine depth, interactivity and stage membership. What a run fixes once is a `Mooring`, an owned local on the run's stack lent as `&Mooring`, disjoint from `&mut Shell`. The run's loan is `io`, `scope` and the call-site register, taken through `IoLoan` and restored on `Drop` ([[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]]).
- **The surface is run-scoped.** The sink lives on the `Mooring`, is installed only by a run, and holds no liveness role. Same-thread children inherit it; a deferred worker gets a bounded buffer instead and delivers once at completion ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]).
- **Core is synchronous.** The seam is a synchronous `EventSink` that takes first-order data; core names no async runtime and no host arms a process lifetime ([[invariants/ral-core-is-synchronous|ral-core-is-synchronous]]). A host that wants an animated UI runs the call on its own thread.
- **Every host is a request supplier.** The REPL, batch and exarch build a `Run`, dispatch it and render the `Report` ([[internals/a-run-end-to-end|a-run-end-to-end]], [[design/engine-protocol|engine-protocol]]).

## Rejected

- **An async run entry driven by `tokio::select!` with a one-shot done future.** The evaluator is CPU-bound, so async on a reactor starves the UI it is meant to keep live, and colouring the evaluator async is a large rewrite for negative benefit. The done future buys no correctness the synchronous return lacks, and a `select!` input arm adds a second owner of terminal input.
- **A per-turn pump whose loop ends on a completion sentinel through the event channel.** It works but keeps a bespoke completion contract in the host.
- **A `!Send` surface (`Rc`), so that moving it into a session worker is a compile error.** It makes `Shell` `!Send`, pins evaluation to the driver thread, and guards thread confinement when the bug is a surface outliving its run.
- **Clearing the surface when a worker is spawned and keeping the channel-as-completion loop.** It fixes the instance and leaves the footgun.
- **Eval and render on one thread with no channel.** It kills the bug and gives up live animation during a blocking tool call.
- **One evaluator entry with boolean flags** (buffered, timeout, ceiling). Flags do not carry the sinks or the foreground scope, the axes that differ; the request carries policy as data.
- **Ending every worker at the run boundary.** `spawn` exists for work that outlives a run; only a run's own stages die with it, so the run's foreground scope is a child of the session's.
- **Host-visible or private mirrors of the request and report** (a frame beside the request, an outcome beside the report). A mirror invites drift, and exposing the materialised streams to hosts reopens the frame-construction API under another name.

## Consequences

- A host's evaluation code is a request builder and a report renderer.
- Capture, timeout classification and status are computed once, beside the state that proves them.
- A scan pins the boundary: `ral_core` names no async runtime and hosts do not arm lifetimes.

## Where

- `core/src/shell/run.rs`: `Shell::run`, `RunRequest`, `RunReport`, `IoLoan`, `run_framed`.
- `core/src/shell/runtime/mooring.rs`: `Mooring`, `EventSink`, `SurfaceSink`; `core/src/shell/runtime/state/mod.rs`: `SessionState`, `LocalState`.
- `core/src/protocol.rs`: `Run`, `Program`.
- `lint/tests/arch/seams.rs`: `ral_core_names_no_async_runtime`, `hosts_do_not_arm_process_lifetimes`.
