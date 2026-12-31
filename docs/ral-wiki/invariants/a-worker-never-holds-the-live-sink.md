# A session worker never holds the live sink

**A session-owned worker surfaces only to the session host, each event as it happens, its `done` after its terminal state is published.**

## Why

- The live sink belongs to the run: a session worker outlives its run's report, and a card arriving after it would splice into sealed scrollback.
- A session worker's mooring is rebuilt for its thread with a `ToSession` as its surface: it hands each event to the session host, never to the run's sink. Without a session host it has no surface and its events are dropped.
- `done` follows `CompletionPermit::finish`, so a host woken by it never sees the worker still `running` or `stopping`.
- Nothing waits for the worker to end: what it did is told as it did it ([[invariants/an-effect-is-recorded-before-the-next-step|an-effect-is-recorded-before-the-next-step]]).
- A group-owned child inherits its caller's surface and tells no `done` of its own. In a foreground gather that surface is the run's; within a session worker it is the worker's.

## Where

- `Mooring::for_thread` constructs a `ThreadMooring` with the selected surface and the `SessionHost`, but not the run's enquiry handler or terminal authority (`core/src/shell/runtime/mooring.rs`); `spawn_child` picks the surface by owner (`core/src/shell/concurrency/birth.rs`); `ToSession` (`core/src/shell/concurrency/birth.rs`).
- Order: `CompletionPermit::finish` publishes the end, then `birth.rs` surfaces `done` (`core/src/shell/concurrency/handle.rs`, `birth.rs`). A gather's child that outlived the grace may still surface after it.
- Tests: `a_worker_delivers_as_it_goes_and_done_last`, `a_session_host_cannot_hold_up_an_await` (`core/src/shell/builtins/concurrency/tests.rs`), `a_running_worker_has_its_edit_in_the_log` (`exarch/src/agent/arrival/tests.rs`).

## See also

[[internals/workers|workers]], [[design/engine-protocol|engine-protocol]]; `docs/SPEC.md` §11.2.
