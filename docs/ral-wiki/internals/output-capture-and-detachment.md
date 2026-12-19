---
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [Connection, PendingDrains::start, Drains::join_under, Drains::hand_off, drained, SINK_BUFFER_CAP, arm_lifetime, spawn_child, Prepared::detach, Launch::spawn_detached, LaunchFailure::DetachInDomain, Ownership::Surrendered]
---

# Output capture and detachment

**A run captures a child's output by draining its pipe to EOF, so work that never closes the pipe is bounded by the foreground wall; `spawn` moves it onto a session worker and `detach` renounces it.** A long-running server is the canonical case: run inline it holds the call to the wall and is killed with its tree; spawned it returns at once and lives until it completes, is cancelled or the session ends; detached it outlives the session.

## Capture is a drain to EOF

A captured stream is a buffer sink fed by a drain thread over a pipe the parent owns ([[internals/pipeline-execution|pipeline-execution]]: `Connection` makes the pipe before spawn, `PendingDrains` keeps its reader with the sink and starts the drain). The frame that turns bytes into a value is [[design/capture|capture]], a separate mechanism.

- Each drain reads to EOF even after writes to its destination fail, then flushes.
- The drain is joined after the child's end is filed and after the kill: settlement disposes of a guest command's domain, joins the drains under the run's scope (`Drains::join_under`), and only then reads the ending (`drained`). A foreground command returns only after every byte the child wrote has been copied and the pipe has closed.
- **The release is EOF, not exit.** A pipe closes when its last writer closes, so an exited child that left a grandchild holding the inherited write end keeps the drain blocked.
- A join under a cause in force kills the owned group once, a slice at a time, so a survivor holding the pipe cannot hold the run past the stop. A child cut for a dead write, and a collector dropped by an unwind, detach their drains instead of joining them ([[invariants/a-teardown-kills-before-it-joins|a-teardown-kills-before-it-joins]]).
- The join never delays the terminal ([[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]]).
- **In a synod guest** a populated command domain at the command's own end is adopted by the session, and its drains are handed off (`Drains::hand_off`): each delivers exactly the bytes already in its pipe, then discards to EOF. The capture is exact and nothing waits ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).
- A failed start keeps its already-started drains until its caller settles them ([[internals/pipeline-execution|pipeline-execution]]).

## A never-closing pipe is bounded by the wall

A server holds stdout open for its whole life, so its drain never sees EOF and the foreground blocks.

- **The release is the foreground wall.** The run request carries a wall, armed on the foreground scope as a disarmable entry on the shared deadline scheduler (`arm_lifetime`); on expiry the child's collector, which reads the scope every slice, tears the group down. exarch arms its call wall at 60 s by default (`CALL_TIMEOUT_SECS`), overridable per call by `timeout_secs`.
- A headless exarch external leads a session of its own, so the teardown's `SIGTERM` and then `SIGKILL` reach the whole group, grandchildren included. Every copy of the write end closes, the drain sees EOF, and the call returns at the wall with status 124 ([[internals/cancellation|cancellation]]).
- The report names the cause, not the signal: a death by the wall's own teardown signal reads `timed out`, not `killed by signal 15`.
- An inline command that never closes its pipe is work the run cannot finish, so the run bounds it and kills its tree.

## Buffers are capped

- Capture and worker buffers keep an exact prefix up to `SINK_BUFFER_CAP` and count and drop the rest, and the write still succeeds. The drain therefore keeps reading, so a chatty server never fills its pipe and memory stays bounded. Audit tees have their own, smaller cap; the values are on [[map/core/io|the io map]].
- A cut is reported by the reader of the buffer, never on the write path: capture refuses a cut prefix ([[design/capture|capture]]), a worker's replay writes the prefix and a note on stderr, and `poll` shows the prefix.

## `spawn` moves the work off the run

`spawn { … }` returns a handle at once and runs its body on a worker thread whose scope hangs off the session's root, not the run. The run's wall and interrupts do not reach it ([[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]]).

- The worker writes to its own per-handle buffers (`spawn_child`), handed to the handle's result when it settles. No run-owned pipe exists for it to hold open, so the run cannot stall on it.
- Ownership, the registry, retention and `workers` listing are [[internals/workers|workers]].
- Under exarch a server is spawned, read with `poll` on later runs and ended with `cancel`. A log that must outlive the buffer cap is redirected to a file inside the block.

## `detach` renounces the session

Every mechanism above presupposes a thread the session can still reach. `detach desc program [args]` gives that up and returns a receipt `[pid: Int, desc: String]`; the session never waits for, signals or reaps the survivor, and no registry entry exists ([[decisions/260727_detach-under-a-grant|detach-under-a-grant]]).

- The call is judged like any exec: the program is resolved as `^program` would be, bypassing bindings and handlers, and admitted by the grant stack. Only the last act differs (`Prepared::detach`).
- `Launch::spawn_detached` double-forks. The intermediate returns the grandchild's pid down a pipe and exits, so no collector ever holds a group id that names the survivor. The grandchild calls `setsid` itself, because a bare double fork leaves its group named by the intermediate's recyclable pid, and its three standard streams are `/dev/null`. No drain exists, so no buffer cap applies.
- A successful spawn means the grandchild exec'd. A later failure to recover the pid is `Survivor::Unnamed`, which tells the user that a program runs that nothing can stop by pid.
- A detached process keeps its projection for life. With `Ownership::Surrendered` the wrapper keeps its namespaces, but the parent can neither address the detached process through the warrant nor end it by exiting ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]). In a guest, all survivors join one shared detached cgroup under the same limits as a command.
- The verb is absent where the host omits it (Unix only), and refused by a `shell` list without `` `detach ``.
- **Only the session's own shell detaches.** A ral inside a guest command's domain refuses `detach` before preparing anything (`LaunchFailure::DetachInDomain`), because the domain ends with its command or session and nothing started there could outlive it. A program that daemonises there is adopted by the session instead.

See also [[design/exec|exec]], [[map/exarch/shell-eval|shell-eval]] (the frame that arms the wall), [[map/core/process|process]]; `docs/SPEC.md` §11.2, §11.4, §11.5.
