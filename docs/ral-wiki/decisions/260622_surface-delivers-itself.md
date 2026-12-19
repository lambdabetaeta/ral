---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [DeferredSink, DeferredSurface, CompletionPermit, DoneEvent, SessionEvent::DeferredSurface, Mooring::for_thread, SurfacePoster, Input::Surface, Agent::admit]
---

# A worker's `surface` is a second channel, scoped to the session

**A worker's surface goes on a deferred, session-scoped channel and is delivered once at completion; the live channel belongs to the run.** `surface` speaks one vocabulary on two channels because two lifetimes receive it: a foreground run's dispatch, and the session a worker outlives its run in.

## Context

- A session worker outlives the run that spawned it ([[decisions/261020_gather|gather]]).
- A worker must not hold the live sink: a card arriving after the run's `Report` would splice into sealed scrollback ([[invariants/a-worker-never-holds-the-live-sink|a-worker-never-holds-the-live-sink]]).
- A worker's surfaced cards, and the fact of its completion, must still reach the host without anyone polling for them.

## Decision

- **Two channels, one vocabulary.** The live channel is `Event::Surface`, inside a dispatch's window. The deferred channel is `SessionEvent::DeferredSurface`, outside any dispatch, received by the host's `DeferredSink`. Both carry first-order values decoded by the same function, so a card renders the same on either, only later on the second.
- **Read as effects**, a `surface` operation is handled by the innermost host handler whose lifetime contains its producer: the dispatch for a run, the session for a worker. A new kind of event is a class on the channel whose scope fits it; only a new scope makes a new channel ([[design/engine-protocol|engine-protocol]], [[related/asynchronous-effects|asynchronous-effects]]).
- **The worker buffers and delivers once.** A session worker's surface is a `DeferredSurface`: a bounded buffer (an overflow marker past the cap) over the session's sink. Its thread flushes the buffer plus a `DoneEvent` `{id, title, elapsed-ms, outcome}` after its completion permit has published the terminal state, on every exit: return, raise or panic. A host woken by the batch therefore never sees the worker still `running` or `stopping`.
- **No sink, no surface.** A mooring without a deferred sink gives its session workers no surface; what they would have surfaced is dropped.
- **`watch` streams on the same channel.** Each line leaves as a one-value `` `watch `` delivery as it arrives, deferred and rendered at a boundary.
- **Thread moorings are rebuilt.** `Mooring::for_thread` carries the session sink into every worker and stage thread and denies the enquiry handler and terminal access, so a nested session `spawn` delivers at its own completion. A gather's child takes the run's live surface instead and flushes no `done`.
- **The host announces only unclaimed completions.** A batch carries the engine generation that produced it; exarch drops a batch from a replaced engine and replays the rest into the agent's record as a live run's values are. It wakes the model with the completion notice only if the worker's row is still unclaimed when the batch arrives, so a worker already awaited, raced or cancelled does not wake it again.

## Rejected

- **A control class on the live channel**, carrying the live handle to an exarch waiter thread: a handle in the payload breaks first-order transport, and a second observer of the handle needs a shared settle.
- **Replay on `await`** into the awaiting run, arbitrated against the flush by a shared latch: the flush precedes the claim, so the replay could never win.
- **Deferring the foreground too:** the foreground is the live frame, and deferring it loses intra-turn progress.

## Consequences

- A worker can neither render at once nor enquire, because nothing it holds can: its mooring has neither a live sink nor an enquiry handler.
- A late card cannot splice: the deferred channel renders only at a boundary, as fresh scrollback.
- A batch is first-order data, so it crosses the wire and lands in the session record without special cases ([[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]]).

## Where

- `core/src/shell/runtime/mooring.rs`: `DeferredSink`, `Mooring::for_thread`.
- `core/src/shell/concurrency/handle.rs`: `CompletionPermit`; `core/src/shell/concurrency/surface.rs`: `DeferredSurface`.
- `core/src/shell/concurrency/registry.rs`: `DoneEvent`.
- `core/src/shell/concurrency/birth.rs`: `spawn_child`, publishing the terminal state before the flush.
- `core/src/protocol.rs`: `SessionEvent::DeferredSurface`, carried by `core/src/carrier/wire/{serve,front}.rs`.
- `exarch/src/shell_eval.rs`: `SurfacePoster`, which posts `Input::Surface` (`exarch/src/bus/mailbox.rs`) to the agent's address; `exarch/src/agent/arrival.rs`: `Agent::admit`; `exarch/src/bus/post.rs`: the completion notice.
- Mechanism: [[internals/workers|workers]].
