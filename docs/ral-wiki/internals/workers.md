---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
anchors: [spawn_child, WorkerParent, WorkerGroupGuard, exit_worker_group, gathered, HandleInner, CompletionPermit, Sample, first_ready, convert_own_stop, DeferredSurface, ThreadMooring, WorkerRegistryHandle]
---

# Workers

**A worker is a block run on its own thread under the frame that owns it — a gather or the session — and its handle is claimed once while its bytes and ending wait in bounded buffers.** `spawn` and `watch` are the only births. `detach` is not one: it starts a process, with no thread, handle or registry entry ([[internals/output-capture-and-detachment|output-capture-and-detachment]]). The decision is [[decisions/261020_gather|gather]]; the endings a worker can have are [[design/endings|endings]].

## Birth

`spawn [TITLE] BODY` first checks its title against the run's `TitlePolicy` (`Required` under exarch refuses an untitled `spawn` before any birth; an untitled worker is otherwise titled `block at <site>`). `watch` takes a mandatory label. Then `spawn_child` serves both, in this order:

1. **Reserve worker capacity** before creating a thread or entry. The cap counts `running` and `stopping` entries and outstanding reservations.
2. **Create a scope node** below the worker parent's `scope`.
3. **Select the owner and sink.** A group child has owner `gather` or `worker N` and inherits the parent's surface route. An ungrouped child belongs to the session and buffers surface events for the deferred sink. The thread inherits neither foreground enquiries nor terminal authority.
4. **Enrol a group child** before starting its thread. A closed group refuses it with `gather-closed` and releases the reservation.
5. **Register the worker** and release its reservation in one locked step. Its body can look up its own row.
6. **Start the thread** with a copy of the parent's dynamic environment (including grants) and a shared registry. Stdin is empty; stdout and stderr are per-handle buffers. `watch` leaves the buffers empty and hands each stream's lines to the deferred sink; every clone of the sink continues the stream's one partial line, held up to 64 KiB. Delivery can fail, and a broken pipe there is the closed standard output of any run: ral's own write raises an unowned `reader-gone` stop, and a program's drain reports it ([[internals/output-capture-and-detachment|output-capture-and-detachment]]). If the OS refuses to start the thread, the handle is claimed and its entry leaves at the next registry read.
7. **Announce session workers** only after the thread starts.

## Worker parent and group

A shell's `WorkerParent` fixes the scope and optional group of new workers.

- At the entry of any run but a batch script the parent is the session scope with no group. A pipeline stage inherits the enclosing shell's worker parent.
- A worker body opens a group under its own scope. Its children are `Owner::Worker`, so cancelling the parent reaches them ([[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]]).
- A batch script opens a group under the run's home, as a worker body does (`gathered`).
- A `gather { … }` opens a group under its entry scope. A `within` in the body leaves the worker parent unchanged.
- `WorkerGroupGuard` closes enrolment before `exit_worker_group` joins children on return or cancels and drains them on halt. The drained workers' audit trails, left in the group, then join the shell's ([[design/audit|audit]]). Closing enrolment rejects late children from stages still unwinding ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]).

## The handle

Clones of a live handle compare by the identity of the shared allocation that holds its state and buffer references. Each `ByteBuffer` is an `Arc<CapturedBytes>`. A mutex protects the state; only the handle's `CompletionPermit` publishes the ending.

| state | meaning | leaves by |
|---|---|---|
| `running` | the thread is executing | the permit finishes (`ready`), or `cancel` (`stopping`) |
| `stopping` | claimed by `cancel`; its node is already struck and the thread is unwinding | the permit finishes (`consumed`, result discarded) |
| `ready` | ended, result unclaimed | a claim (`consumed`) |
| `consumed` | ended, result moved out | never |

- **Cancel strikes the node before the state becomes `stopping`**, under the state lock, so an observer of `stopping` always finds the cancel signalled.
- **The permit** moves the buffers out, stamps the end and installs the result in one locked step. A permit dropped unfinished publishes a panic ending, so no handle stays `running` over a dead thread.
- **Time** is two stamps, birth and end; `elapsed` is read off them and freezes at the end stamp.
- **Buffers** keep an exact prefix up to the sink buffer cap and count the rest ([[map/core/io|io]]). `await` replays the prefix and the count of what was cut, so a capture of it fails rather than bind the prefix ([[design/capture|capture]]), writes a note, and fails itself where neither tells ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]).
- **Lock order** is registry or worker group, then handle state, then buffers.

## Claiming and observing

A result is claimed exactly once ([[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]]), by `await`, `race`, `cancel` or the gather's join.

- **One wait serves all.** `first_ready` polls the caller's scope before every sweep of the handles, sleeping between sweeps until a worker publishes, at most `POLL_SLICE` ([[internals/cancellation|cancellation]]), so a stop unwinds the wait without claiming and a pending stop is never lost to an already-`ready` worker.
- **`await`** claims the result, replays stdout then stderr to the awaiter's sinks and ends as the block ended, but for a cut that nothing else would tell ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]).
- **`race`** claims the first `ready` handle, then claims, cancels and drains every other one within the cleanup grace, muting the watched ones as it stops them, so that not even their releases are heard; `cancel` mutes nothing, nor does a `race` mute a worker that was cancelled before. A stop during the wait claims and cancels nothing. An empty list, or a list with every handle claimed, fails.
- **`cancel`** moves `running` to `stopping` and `ready` to `consumed`; on a claimed handle it does nothing.
- **`poll`, `is-done` and `first-settled`** claim nothing ([[invariants/a-poll-never-consumes|a-poll-never-consumes]]). `poll` reports `running`, `stopping`, `ready` or `consumed` from one snapshot and never fails because a handle was claimed; in `ready` its `outcome` is how the block ended, as data (`` `ok `` value, `` `err `` record, `` `exited `` status, `` `stopped `` cause), so only `await` and `race` raise an ending; a panic alone resumes its unwind. `is-done` is true for `ready` and `consumed`. `first-settled` is the index of the first `ready` handle, skipping claimed ones.

## Completion

When the worker's base ends, its thread runs these steps in order, a gather's child leaving its audit trail in the group before the second:

1. A watched stream's unfinished line is written, here and nowhere earlier; one that finds no reader turns a value or a failure into an unowned `reader-gone` stop; and `convert_own_stop` turns a `cancelled` or `timed out` stop whose owner is not the session root into the handle's own error. A root cause or an interrupt passes as the stop it is ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]]).
2. The permit publishes the ending: `ready`, or `consumed` if the worker was `stopping`. With it goes the ending as data, rendered against the worker's own sources, since a lister's registry need not hold the files a failure names.
3. Only then does a session worker's `DeferredSurface` flush its buffered events with one `done` record to the session's deferred sink ([[invariants/a-worker-never-holds-the-live-sink|a-worker-never-holds-the-live-sink]], [[decisions/260622_surface-delivers-itself|surface-delivers-itself]]). The buffer holds a bounded number of events and ends in an overflow marker past it.

The thread drops its shell and returns its live-thread ticket last. So `await`, `race` and a gather's drain mean that the worker has ended, not that its thread is gone; only the registry's `cancel_all` waits for that.

A gather's child flushes no `done`: its result reaches the session through its enclosing frame. Exarch decodes a delivery before locking the cell and appends its records with the post on one line, if its generation is current. The completion itself rides take-up only if the worker probe still shows an unclaimed row. The engine fence and the record's deferred marking keep old deliveries and foreground call evidence separate ([[internals/agent-lifecycle|agent-lifecycle]], [[internals/session-record|session-record]]). The batch frontend has no such delivery, a script's workers being a gather's.

## The session's workers

- **Last run.** A run with `Run.last` (the ral batch's script) is a gather's body (`gathered`), so it has no session worker ([[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]]).
- **Session end.** Dropping the `Owned` registry handle cancels every entry and waits up to one shared grace for live threads. Workers have `Shared` handles; dropping them leaves the registry running. `/clear` also cancels and drains the registry.
- **Retention.** A `consumed` entry leaves the registry at its next read, under the registry lock. A host that arms retention (exarch: `SETTLED_WORKER_RETENTION`, 256 ral calls, ticked once per source run, at run entry) lets a `ready` entry expire that many calls after the first ready boundary that saw it; expiry leaves a reap notice emitted as a `notice` surface event. Gather-owned entries and children of a live worker are never swept, and a host that arms nothing keeps `ready` entries indefinitely.
- **The listing.** `workers` returns one row per unconsumed entry in id order: `id`, `title`, `owner` (`session`, `worker N` or `gather`), `state`, `started`, `elapsed`, `settled`. A row is data read from one snapshot of the handle, never a handle, so it crosses the engine protocol; the host probe adds `retention-left`.
- **Bindings.** A name whose value reaches a `running` or `stopping` handle is never pruned by the binding lease ([[internals/binding-leases|binding-leases]]).

## Across a boundary

A child shell receives only the title of a handle, as a withheld handle; observing one fails ([[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]]).

See [[map/core/builtins|builtins]], [[map/core/shell-state|shell-state]], [[internals/cancellation|cancellation]]; `docs/SPEC.md` §11.
