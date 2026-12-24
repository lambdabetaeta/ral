---
status: active
amended_by: [decisions/261016_delimiters-are-handlers-for-poll]
verified_at_commit: c6a023bd9
verified_at_date: 2026-12-20
anchors: [Edge, HeldEdge, Sink::Pipe, Shell::write_sink, listen, StageHandle::cut, StageObservation::names, StageObservation::forgiven, ExternalEnd::observe]
---

# The cut is at the write

**Pipeline reader exit is not a cut: write evidence justifies a cut, and forgiveness requires attribution to that stage.**

## Context

- A non-final stage's output is owed to its reader. Once the reader has ended, further output is owed to nobody, so the producer must end, and that ending must not read as its failure.
- ral holds a duplicate of each interior edge's read end until the writer is observed. EOF is a fact about the write end; SIGPIPE and EPIPE are facts about the read end, so with a second read end always open neither reaches the writer. A producer's own signal disposition never decides its pipeline's verdict.
- The hold also removes a race. Without it a producer blocked in `write(2)` is woken by EPIPE the instant the last read end closes, before ral can act, and a producer that checks its write errors beats the kill.
- The kill is `SIGKILL` (`TerminateProcess` with a distinctive code on Windows). Any catchable signal hands the verdict back to the producer's handler table.
- A recorded exit status is never rewritten. The kill is sent only before the stage is waited, so it lands on a live process or a zombie, and a zombie's status cannot change.
- Cancellation outranks forgiveness. A death attributed to a cancellation in force is kept even when the signal ral sent was `SIGKILL`: stages and children carry the strongest cause written on them, and a stronger cause displaces the reader-gone one.
- A producer can exit on its own account before the kill lands. Its recorded exit is kept.

## Decision

- Marking an edge dead does not by itself stop its writer. A managed attempt can establish a dead write even on a full Unix pipe where no byte lands. It raises the local reader-gone cause on the writing stage's node, so even a caller that discards the result cannot discard the strike. Only the collector consumes the stage's stop ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]]).
- A raw descriptor bypasses that check, even for a child in a thread stage. A sentinel discards a sampled prefix on the held reader and offers the first byte past it as a cue; only the collector acts on that cue for a stage that is still live. The snapshot is not atomic with marking the edge dead, so it can miss a racing write ([[internals/pipeline-execution|pipeline-execution]]).
- Forgiveness is by the stage's own node for a thread stop, or by the sent cause for a matching external death ([[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]]).
- At the outer edge no sentinel stands: a program may hold the run's own stdout. When such a program fails, ral asks that stream whether it still has a reader (`stdout_abandoned`), and if not the ending is the closed-stdout stop (`command::ending`), which takes the other stages down as a ral stage's does. It asks when the program ends, and not of one the collector signalled. The question is about the edge, never the program's signal, so the objection to the causal SIGPIPE rule below does not apply; a failure of its own that happens after the reader left is read the same way, since its writes cannot be seen. A drained stream is closed at the first broken pipe (`io::child`), so the program behind it hears what an inheriting one would. Windows cannot ask.
- A stage whose root redirect sends all of stdout to a file never performs the write the cut watches for, so `cmd > file | next` runs `cmd` to completion without a special case.

## Rejected

- **The demand rule: cut a stage the instant its reader is reaped.** The cut then lands wherever the scheduler leaves the stage, before its first write or before its child is exec'd: lazy IO with concurrency. Measured over 20 runs each, `sh -c 'echo world >&2; echo hello' | true` lost `world` every time, `!{ sh -c 'echo hello; echo x > f' } | true` never created `f`, and `sh -c 'exit 3' | true` kept its 3 in no run, a genuine failure laundered into success.
- **A hybrid: cut ral's own writes at the write, kill a process when its reader leaves.** Two rules where one suffices, and `sh -c 'echo world >&2; echo hello' | true` stays as racy.
- **Close the held read end and let the process take EPIPE.** The verdict again depends on the producer's disposition.
- **Drain the dead edge for ever and let the process finish.** `yes | true` never ends.
- **The causal SIGPIPE rule: forgive exactly the death SIGPIPE caused.** `python3 -c "for i in range(10**7): print(0)" | head -1` fails with Python's own status, because Python ignores SIGPIPE, takes EPIPE from `write`, and exits on its own account: the same cause with the opposite verdict, decided by a disposition the author chose for other reasons. Rust's `std` ignores the signal the same way.
- **A catchable stop signal.** The producer's handler chooses the exit status, which is the same dependence in a new shape.
- **On Windows, `STATUS_PIPE_CLOSING` as SIGPIPE's analogue.** No process exits with it. A cut-short Windows producer exits with whatever its author chose: `0` for a bundled `yes`, `1` for a GNU-style tool, `3328` for the MSYS2 `yes.exe` (SIGPIPE's 13 in Cygwin's wait-status encoding). Any constant is a guess at a foreign convention.
- **An exit-order clock: forgive a producer that exited after its reader.** Windows could read `GetProcessTimes`, but Unix records no exit instant; the only witness is when a reaping thread wakes. For `yes | head -1` the two deaths are one cascade microseconds apart and the stamps invert on a double-digit percentage of runs, reporting 141; `sh -c 'exit 1' | head -1` inverts the other way and turns a genuine failure into success. A probabilistic verdict is not a verdict.

## Consequences

- `yes | head -1` exits 0. `!{ yes; exit 5 } | head -1` exits 0, cut mid-`yes`, so the `exit` never runs. `sh -c 'exit 3' | true` exits 3, since it never writes and is never cut. `sh -c 'echo world >&2; echo hello' | true` prints `world` and exits 0. `!{ echo x > f; echo hello } | !{ return () }` writes `f`.
- Reader exit alone does not cut a nonwriting stage: `sleep 1000 | true` waits for the sleep.
- A producer cannot opt out of a cut by ignoring SIGPIPE; one that must run to completion is its own statement, or is spawned.

## Where

- `Edge`: `core/src/io/edge.rs`. `Sink::Pipe`, `write_sliced`: `core/src/io/sink.rs`; `Shell::write_sink`: `core/src/shell/runtime/state/mod.rs`.
- `HeldEdge`: `core/src/shell/exec/pipeline/route.rs`. The sentinel `listen`: `core/src/shell/exec/pipeline/sentinel.rs`. `StageHandle::listen`, `cut`: `core/src/shell/exec/pipeline/stage.rs`.
- Forgiveness: `StageObservation::names`, `forgiven`, `ExternalEnd::observe`: `core/src/shell/exec/pipeline/collect.rs`.
- Invariants: [[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]], [[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]]. Settlement: [[internals/pipeline-collector|pipeline-collector]]. Meaning of a pipeline: [[design/pipelines|pipelines]].
