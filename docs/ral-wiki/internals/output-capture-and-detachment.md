---
verified_at_commit: c6a023bd9
verified_at_date: 2026-12-20
anchors: [Connection, Drains::join_under, Drains::finish_cut, Drains::hand_off, pending_bytes, drained, install_terminal, arm_lifetime, spawn_child, Prepared::detach, Launch::spawn_detached, LaunchFailure::DetachInDomain, Shell::keep, Shell::narrow]
---

# Output capture and detachment

**A run settles captured child output before publication: ordinary delivery ends at EOF, while a reader-gone cut, a teardown or a hand-off delivers a finite prefix.**

## Three ways to settle a drain

A drain serves one distinct destination through the pipe it owns before spawn ([[internals/pipeline-execution|pipeline-execution]]). The frame that turns bytes into a value is [[design/capture|capture]], a separate mechanism.

- **EOF join.** `join_under` waits for the last writer to close, not just the child to exit, background children included. Once cancelled it waits no longer: it kills the owned group once, and each drain delivers the finite prefix its pipe then holds. On Windows it keeps interrupting blocked drains until they have.
- **Finite finish.** A reader-gone cut ends so, and a teardown that puts no cause on the scope, as an `exit` in a stage does: a process that left the group could hold the pipe for good. `finish_cut` delivers the finite prefix, releases the sink, closes the reader and joins the drain without waiting for descendant EOF.
- **A destination with no reader ends its drain.** A broken pipe from the sink closes the drain's read end, so the program hears of it as one holding that stream would ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]). After any other fault the drain reads on, so that the program is not killed and the buffer of a tee is still filled, but keeps the first fault as its own end (`DrainFailure::Sink`): output that did not arrive fails the command, as it would had the program held the destination. So does a redirect's FIFO whose reader has gone, since the program may have written its last. A lost reader of the run's own output, being a stop, outranks both.
- **Linux hand-off.** `hand_off` uses the same finite delivery boundary. Each drain checks for hang-up before counting, releases its sink, and reports any stream that may still have a writer. For a held stream it discards to EOF without a sink, so survivors do not get EPIPE from the hand-off. The collector waits for the replies, not the discard loops.
- **Domain disposition.** In the guest, cancellation finishes the domain before the selected join or finite finish. An empty domain is released, but its emptiness does not prove pipe EOF. Cleanup failure or possible adoption needs hand-off; held-stream reporting is independent of delivery failure or panic, and adoption is resolved before rethrowing a hand-off panic ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).
- Dropping a drain on unwind does not join it. Failed starts keep their drains until the launch's caller can settle them ([[internals/pipeline-execution|pipeline-execution]]).

## The finite delivery boundary

- Request every drain before waiting on any. After any in-flight chunk is delivered, each reader takes one count of its unread bytes at its next read boundary. It delivers at most that quota, or stops at earlier EOF. A successful racing read is delivered before the count; a retry that consumed nothing rechecks control. This is one boundary per reader, not a timestamp at child death.
- **Unix.** An ordinary read waits on both the source and a wake descriptor (Linux eventfd, otherwise a pipe). A cut request takes priority over ready input. A wake pipe closed without a request is removed from polling; ordinary delivery continues.
- **Windows.** Reads block. A drain holds its gate across all sink work and the finite pass, releasing it only for an ordinary read. The coordinator publishes sticky requests independently of the gates, skips busy gates, and interrupts only while holding the gate of an unfinished drain in its ordinary read window. It retries because an interrupt can arrive just before the read starts. A blocked sink cannot prevent waking a peer or become the target of a cut interrupt.
- The count includes queued bytes even after the last writer closes. A real poll, count or read error is retained, even if it predates the request; it is not EOF.
- Tees append to the buffer first, and a sink write fault does not stop source delivery; it is reported once the source has ended. Drains release their sinks before reporting the finite outcome, including after a source error; they complete no watched line, which is the worker's to finish. A write of the run's own output that finds no reader is the exception to both: the drain closes its pipe, so that the program hears, and fails with a broken pipe, which the collector makes an unowned `reader-gone` stop outranking the program's failure. All sink phases end before a finite error or panic escapes.
- A blocked sink delays publication; no timeout substitutes for sink release. After settlement, no settled drain can add to audit, capture or worker buffers. The collector ranks delivery errors before constructing records ([[internals/pipeline-collector|pipeline-collector]]).

## A never-closing pipe is bounded by the wall

A server holds stdout open for its whole life, so its drain never sees EOF and the foreground blocks.

- **The release is the foreground wall.** The run request carries a wall, armed on the foreground scope as a disarmable entry on the shared deadline scheduler (`arm_lifetime`); on expiry the child's collector, which reads the scope every slice, tears the group down. exarch arms its call wall at 60 s by default (`CALL_TIMEOUT_SECS`), overridable per call by `timeout_secs`.
- A headless exarch external leads a session of its own, so the teardown's `SIGTERM` and then `SIGKILL` reach the whole group, grandchildren included, and the call returns at the wall with status 124 ([[internals/cancellation|cancellation]]). What the group said on its way down is in the pipes, and is delivered.
- A process that left the group (`setsid -f`) keeps its copy of the write end. The wall, or Ctrl-C, still returns the call: the drain takes what the pipe holds and closes its reader. On a host the process lives on, unhunted, and its next write fails; in a guest it is in the command's cgroup and dies with it.
- A command with no group of its own (an external inside a pipeline's ral-written stage, say) has no group for the collector to kill: what its descendants say after it has gone is not waited for once cancelled.
- The report names the cause, not the signal: a death by the wall's own teardown signal reads `timed out`, not `killed by signal 15`.
- An inline command that never closes its pipe is work the run cannot finish, so the run bounds it and kills its tree.

## Buffers are capped

- Capture and worker buffers keep an exact prefix up to `SINK_BUFFER_CAP` and count and drop the rest, and the write still succeeds. The drain therefore keeps reading, so a chatty server never fills its pipe and memory stays bounded. Audit tees have their own, smaller cap; the values are on [[map/core/io|the io map]].
- A host that shows less than was captured asks for the rest to be kept (`Run::keep_over`; exarch, which shows a model 10 KB of a stream). Once the trail is closed, the engine writes each longer stream to a file in the folder `output` of the session's scratch and the stream names it (`Retained::file`), so the file lies where the agent's shell can read it, also in a guest or at a place. The engine writes as `temp-file` does, under the session's own grants and at a name it invents, and never through a link in place of the scratch or the folder. It removes none, so that a name the agent has read stays good: their user alone can read the files, and they go with the scratch, which the next exarch to start deletes once its exarchate is over.
- What was printed may hold whatever its session could read, and an exarchate's agents share a scratch. So `Shell::narrow`, by which a `grant` block and a spawn lay their layer, denies the folder in every layer that says anything of files, and a resume does so again where its scratch is another. Whoever reads the folder therefore reads as much as those who write in it; an agent with narrower files has its long outputs cut and not kept. On Windows a deny leaves its parent folder without new entries ([[internals/windows-appcontainer|windows-appcontainer]]), so there a program under such a layer makes nothing directly in the scratch; what is there already, `tmp` among it, stays open to it.
- A cut is reported by the reader of the buffer, never on the write path: capture refuses a cut prefix ([[design/capture|capture]]), a worker's replay writes the prefix and fails ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]), and `poll` shows the prefix and the total.

## `spawn` moves the work off the run

`spawn { … }` returns a handle at once and runs its body on a worker thread under its owner's scope. A gather or a batch script ends its workers; a session worker's scope hangs off the session's root, not the run, so the run's wall and interrupts do not reach it ([[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]]).

- The worker writes to its own per-handle buffers (`spawn_child`), handed to the handle's result when it settles. No run-owned pipe exists for it to hold open, so the run cannot stall on it.
- Ownership, the registry, retention and `workers` listing are [[internals/workers|workers]].
- Under exarch a server is spawned, read with `poll` on later runs and ended with `cancel`. A log that must outlive the buffer cap is redirected to a file inside the block.

## `detach` renounces the session

Every mechanism above presupposes a thread the session can still reach. `detach desc program [args]` gives that up and returns a receipt `[pid: Int, desc: String]`; the session never waits for, signals or reaps the survivor, and no registry entry exists ([[decisions/260727_detach-under-a-grant|detach-under-a-grant]]).

- The call is judged like any exec: the program is resolved as `^$program` would be, bypassing bindings and handlers, and admitted by the grant stack. Only the last act differs (`Prepared::detach`).
- `Launch::spawn_detached` double-forks. The intermediate returns the grandchild's pid down a pipe and exits, so no collector ever holds a group id that names the survivor. The grandchild calls `setsid` itself, because a bare double fork leaves its group named by the intermediate's recyclable pid, and its three standard streams are `/dev/null`. No drain exists, so no buffer cap applies.
- A successful spawn means the grandchild exec'd. A later failure to recover the pid is `Survivor::Unnamed`, which tells the user that a program runs that nothing can stop by pid.
- A detached process keeps its projection for life. With `Ownership::Surrendered` the wrapper keeps its namespaces, but the parent can neither address the detached process through the warrant nor end it by exiting ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]). In a guest, all survivors join one shared detached cgroup under the same limits as a command.
- The verb is absent where the host omits it (Unix only), and refused by a `shell` list without `` `detach ``.
- **Only the session's own shell detaches.** A ral inside a guest command's domain refuses `detach` before preparing anything (`LaunchFailure::DetachInDomain`), because the domain ends with its command or session and nothing started there could outlive it. A program that daemonises there is adopted by the session instead.

See also [[design/exec|exec]], [[map/exarch/shell-eval|shell-eval]] (the frame that arms the wall), [[map/core/process|process]]; `docs/SPEC.md` §11.3, §11.5, §11.7.
