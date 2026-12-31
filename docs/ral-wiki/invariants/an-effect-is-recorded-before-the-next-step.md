# An effect is recorded before the next step

**Whoever first holds an effect that a run surfaces tells it before doing anything else.**

## Why

- An exarchate that is quit, or whose process ends, has already said what it wrote and ran; queued, its effects were thrown away, and a resume said that it recorded none.
- A worker's write stands before what it asks next, for in process the thread that did it tells it, and over a socket the reader does, which queues none.
- Once a call is accounted for, its listener is deaf: a worker that outlives the call lays no effect at the next one's feet.
- A loose worker's effect is told as it happens too, to the session host, and recorded as `deferred`: it is no call's evidence. Such a row asks for no sync of its own: the owner certifies what was written before it, and the worker's ending certifies all before that.
- A loose worker's effect is recorded only while its shell is the agent's. A quit, a close, a `/clear`, a rebind and an engine's replacement refuse its rows before its engine has ended, so what it does in between is in no log.
- A row is appended, not certified: this is order, and evidence that reached the surviving log, not a promise against a power cut.

## Where

- `Host::listener` and `EventSink` (`core/src/carrier.rs`, `core/src/shell/runtime/mooring.rs`), `Line::deliver` (`core/src/carrier/socket/line.rs`), `SurfaceApplier` (`exarch/src/shell_eval/surface.rs`), `ToSession` (`core/src/shell/concurrency/birth.rs`), `ShellHost` (`exarch/src/agent/engine.rs`).
- Witnesses: `a_run_in_this_process_is_heard_as_it_goes` (`core/src/carrier/identity/tests.rs`), `a_call_that_is_accounted_for_hears_no_more` (`exarch/src/shell_eval/tests.rs`).

## See also

[[replaying-the-log-rebuilds-the-live-state]].
