# A session worker never holds the live sink

**A session-owned worker surfaces only to the session's deferred sink, delivered once at completion after its terminal state is published.**

## Why

- The live sink belongs to the run: a session worker outlives its run's report, and a card arriving after it would splice into sealed scrollback.
- A session worker's mooring is rebuilt for its thread with a `DeferredSurface` as its surface: a bounded buffer over the session's sink, never the run's. Without a deferred sink it has no surface and its events are dropped.
- The flush follows `CompletionPermit::finish`, so a host woken by the batch never sees the worker still `running` or `stopping`.
- A gather's child takes the run's live surface instead, because its gather ends it, within the cleanup grace, before the run reports; it flushes no `done`.

## Where

- `Mooring::for_thread` and the `DeferredSink` trait (`core/src/shell/runtime/mooring.rs`); `spawn_child` picks the surface by owner (`core/src/shell/concurrency/birth.rs`); `DeferredSurface::flush` (`core/src/shell/concurrency/surface.rs`).
- Order: `CompletionPermit::finish` publishes the end, then `DeferredSurface::flush` delivers (`core/src/shell/concurrency/handle.rs`, `birth.rs`).
- Tests: `worker_flushes_done_to_deferred_sink`, `deferred_batch_carries_body_surface_before_done` (`core/src/shell/builtins/concurrency/tests.rs`).

## See also

[[decisions/260622_surface-delivers-itself|surface-delivers-itself]], [[internals/workers|workers]], [[design/engine-protocol|engine-protocol]]; `docs/SPEC.md` §11.1.
