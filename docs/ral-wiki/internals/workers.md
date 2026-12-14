---
verified_at_commit: 5068104a
verified_at_date: 2026-12-14
anchors: [spawn_child, Cradle, BroodGuard, exit_brood, HandleInner, CompletionPermit, Sample, first_ready, convert_own_stop, DeferredSurface, WorkerRegistry, outlive]
---

# Workers

**A worker is a block run on its own thread under the frame that owns it — a gather or the session — and its handle is claimed once while its bytes and ending wait in bounded buffers.** `spawn` and `watch` are the only births. `detach` is not one: it starts a process, with no thread, handle or registry entry ([[internals/output-capture-and-detachment|output-capture-and-detachment]]). The decision is [[decisions/261020_gather|gather]]; the endings a worker can have are [[design/endings|endings]].

## Birth

`spawn [TITLE] BODY` first checks its title against the run's `TitlePolicy` (`Required` under exarch refuses an untitled `spawn` before any birth; an untitled worker is otherwise titled `block at <site>`). `watch` takes a mandatory label. Then `spawn_child` serves both, in this order:

1. **A seat is reserved** before any thread or entry exists. The measure is the entries still `running` or `stopping` plus seats reserved by births in flight; `ready` and `consumed` entries hold none. A refusal names `workers` and `cancel`. The cap is the run's `worker_cap`: none in the ral hosts, `LIVE_WORKER_CAP` (64) under exarch.
2. **The worker's scope node** is a child of its cradle's `under`.
3. **The cradle decides the owner.** With a brood in scope the worker is the brood's child: owner `gather` or `worker N`, writing to the run's live surface, unannounced. With none it is the session's: owner `session`, its surface buffered for the deferred sink, its birth announced.
4. **A brood enrols the worker** before any thread exists. A closed brood refuses the birth with `gather-closed`: no thread starts, no entry is filed, and the seat is freed.
5. **The entry is filed** in the registry, releasing the reservation in the same locked step, so a worker's body finds its own row.
6. **A thread starts** over a child shell that inherits the parent's context (grant stack included) and shares its registry. Its stdin is empty; its stdout and stderr are per-handle byte buffers. A `watch` worker writes line-framed to the deferred sink instead, so its buffers stay empty and `poll` of one shows no bytes. If the OS refuses the thread, the handle is claimed and the entry leaves the registry at its next read.
7. **A session birth is announced** only after its thread started, so a birth refused by the cap, a closed brood or the OS is never announced.

## Cradle and brood

A shell's `Cradle` is where its births hang (`under`) and, inside a gather, the `Brood` that answers for them.

- A run's cradle is loose under the session root: its births are the session's. A pipeline stage shares its parent's cradle.
- A worker's body is an implicit gather: its cradle is owning, under the worker's own node. So a worker's children are `Owner::Worker` and a cancel of the worker reaches them ([[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]]).
- A `gather { … }` is owning under the scope current at its entry. A `within` in its body does not re-parent births, so the run's wall or interrupt reaches them.
- The unique `BroodGuard` owns the brood. `exit_brood` is the one exit rule a gather and a worker's body share: join on return, cancel and drain on halt ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]). Closing enrolment first makes the brood refuse any late birth from a stage thread still unwinding.

## The handle

A handle is one mutex over its state, shared by every clone; its terminal state is published by its sole `CompletionPermit`.

| state | meaning | leaves by |
|---|---|---|
| `running` | the thread is executing | the permit finishes (`ready`), or `cancel` (`stopping`) |
| `stopping` | claimed by `cancel`; its node is already struck and the thread is unwinding | the permit finishes (`consumed`, result discarded) |
| `ready` | ended, result unclaimed | a claim (`consumed`) |
| `consumed` | ended, result moved out | never |

- **Cancel strikes the node before the state becomes `stopping`**, under the state lock, so an observer of `stopping` always finds the cancel signalled.
- **The permit** moves the buffers out, stamps the end and installs the result in one locked step. A permit dropped unfinished publishes a panic ending, so no handle stays `running` over a dead thread.
- **Time** is two stamps, birth and end; `elapsed` is read off them and freezes at the end stamp.
- **Buffers** keep an exact prefix up to the sink buffer cap and count the rest ([[map/core/io|io]]). `await` replays the prefix, then a note on stderr saying how much was cut.
- **Lock order** is registry or brood membership, then handle state, then buffers; nothing re-locks upward. No test pins it.

## Claiming and observing

A result is claimed exactly once ([[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]]), by `await`, `race`, `cancel` or the gather's join.

- **One wait serves all.** `first_ready` polls the caller's scope before every sweep of the handles, sleeping `POLL_SLICE` between sweeps, so a stop unwinds the wait without claiming and a pending stop is never lost to an already-`ready` worker.
- **`await`** claims the result, replays stdout then stderr to the awaiter's sinks and ends as the block ended ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]).
- **`race`** claims the first `ready` handle, then claims, cancels and drains every other one within the cleanup grace, whatever ends the wait. An empty list, or a list with every handle claimed, fails.
- **`cancel`** moves `running` to `stopping` and `ready` to `consumed`; on a claimed handle it does nothing.
- **`poll`, `is-done` and `first-settled`** claim nothing ([[invariants/a-poll-never-consumes|a-poll-never-consumes]]). `poll` reports `running`, `stopping`, `ready` or `consumed` from one snapshot and never fails because a handle was claimed; in `ready` it hands over an ordinary failure as `` `err `` and re-raises an `exit`, a foreign stop or a panic, as `await` would. `is-done` is true for `ready` and `consumed`. `first-settled` is the index of the first `ready` handle, skipping claimed ones.

## Completion

When the worker's base ends, its thread runs these steps in order:

1. Its streams are flushed, and `convert_own_stop` turns a `cancelled` or `timed out` stop whose owner is not the session root into the handle's own error. A root cause or an interrupt passes as the stop it is ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]]).
2. The permit publishes the ending: `ready`, or `consumed` if the worker was `stopping`.
3. Only then does a session worker's `DeferredSurface` flush its buffered events with one `done` record to the session's deferred sink ([[invariants/a-worker-never-holds-the-live-sink|a-worker-never-holds-the-live-sink]], [[decisions/260622_surface-delivers-itself|surface-delivers-itself]]). The buffer holds a bounded number of events and ends in an overflow marker past it.

A gather's child flushes no `done`: its result reaches the session through its owner. A host announces a session worker's `done` only if the registry still has an unclaimed row for it, so a worker awaited, raced or cancelled meanwhile is not announced; batch announces none.

## The session's workers

- **Last run.** A returning run with `Run.last` (the ral batch's) runs `outlive` before its closing poll: it claims each unclaimed session worker in birth order, replays its bytes and drops its ending ([[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]]).
- **Session end.** Dropping the session's owning roster cancels every entry and waits one shared grace for the live-thread census to reach zero. A worker's shell holds the roster shared, so its drop cancels nothing of its parent's. `/clear` runs the same wipe.
- **Retention.** A `consumed` entry leaves the registry at its next read, under the registry lock. A host that arms retention (exarch: `SETTLED_WORKER_RETENTION`, 256 ral calls, ticked once per source run, at run entry) lets a `ready` entry expire that many calls after the first ready boundary that saw it; expiry leaves a reap notice emitted as a `notice` surface event. Gather-owned entries and children of a live worker are never swept, and a host that arms nothing keeps `ready` entries indefinitely.
- **The listing.** `workers` returns one row per unconsumed entry in id order: `id`, `title`, `owner` (`session`, `worker N` or `gather`), `state`, `started`, `elapsed`, `settled`. A row is data read from one snapshot of the handle, never a handle, so it crosses the engine protocol; the host probe adds `retention-left`.
- **Bindings.** A name whose value reaches a `running` or `stopping` handle is never pruned by the binding lease ([[internals/binding-leases|binding-leases]]).

## Across a boundary

A child shell receives only the title of a handle, as a withheld handle; observing one fails ([[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]]).

See [[map/core/builtins|builtins]], [[map/core/shell-state|shell-state]], [[internals/cancellation|cancellation]]; `docs/SPEC.md` §11.
