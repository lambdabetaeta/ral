---
status: active
amended_by: [decisions/261016_delimiters-are-handlers-for-poll]
verified_at_commit: 73c8b90993007e2da4e5fc77d1153fc3bcf7ed58
verified_at_date: 2026-12-20
anchors: [Edge, HeldEdge, Sink::Pipe, Shell::write_sink, listen, StageHandle::cut, StageObservation::names, StageObservation::forgiven, ExternalEnd::observe]
---

# The cut is at the write

**A stage learns its reader is gone at its next write to the dead edge, and the pipeline forgives exactly that stop, by that stage's name; every other status is kept.**

## Context

- A non-final stage's output is owed to its reader. Once the reader has ended, further output is owed to nobody, so the producer must end, and that ending must not read as its failure.
- ral holds a duplicate of each interior edge's read end until the writer is observed. EOF is a fact about the write end; SIGPIPE and EPIPE are facts about the read end, so with a second read end always open neither reaches the writer. A producer's own signal disposition never decides its pipeline's verdict.
- The hold also removes a race. Without it a producer blocked in `write(2)` is woken by EPIPE the instant the last read end closes, before ral can act, and a producer that checks its write errors beats the kill.
- The kill is `SIGKILL` (`TerminateProcess` with a distinctive code on Windows). Any catchable signal hands the verdict back to the producer's handler table.
- A recorded exit status is never rewritten. The kill is sent only before the stage is waited, so it lands on a live process or a zombie, and a zombie's status cannot change.
- Cancellation outranks forgiveness. A death attributed to a cancellation in force is kept even when the signal ral sent was `SIGKILL`: stages and children carry the strongest cause written on them, and a stronger cause displaces the reader-gone one.
- The residual race is a producer that exits on its own account inside the kill's few microseconds. The race picks which event occurs, the exit or the kill; whichever status is recorded is kept.

## Decision

- `Edge` is one interior edge's fate, dead once its reader stage has ended outside a teardown. Marking it dead changes nothing for a stage that is not writing.
- A ral stage's write to a dead edge raises the stop itself. `Sink::Pipe` judges the edge after each chunk it lands, and a chunk that cannot land on a dead edge (pipe full, nobody draining) is the stop too. The stop is `Break::stopped(ReaderGone, Some(stage))`, naming the writing stage's own node, so no `try` in the stage sees it and its shielded cleanups run on the way out ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]]).
- An external's write is invisible to ral, so a sentinel reads the held read end in its place: it discards the bytes pending when the reader ended, which were owed to a reader that left, and takes the first byte written after them as the cue to kill the stage by pid.
- A write in flight when the edge dies completes into ral's own read and is then judged dead.
- The pipeline's one forgiven death is that stop, consumed by the collector by the stage's name: a thread stage's stop naming its own node, and an external's death by the cause the collector sent it. A stop naming any other node is forwarded.
- Everything a stage does before its first dead write is its own account and runs to completion: its stderr, its files, its children that never write the edge, its own exit status if it never writes again.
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
- A stage that never writes again is never cut: `sleep 1000 | true` waits for the sleep, and `cat | head -1` at a terminal returns only after the next typed line reaches `cat`, as in every shell.
- A producer cannot opt out of the cut by ignoring SIGPIPE; one that must run to completion is its own statement, or is spawned.
- The cut is exact for a ral stage and lands within the kill's latency after the first dead write for a process. Stages are concurrent, so which write is first dead is a race; which other effects occur is not. This is SIGPIPE's cut point without its signal-dependent verdict.

## Where

- `Edge`: `core/src/io/edge.rs`. `Sink::Pipe`, `write_sliced`: `core/src/io/sink.rs`; `Shell::write_sink`: `core/src/shell/runtime/state/mod.rs`.
- `HeldEdge`: `core/src/shell/exec/pipeline/route.rs`. The sentinel `listen`: `core/src/shell/exec/pipeline/sentinel.rs`. `StageHandle::listen`, `cut`: `core/src/shell/exec/pipeline/stage.rs`.
- Forgiveness: `StageObservation::names`, `forgiven`, `ExternalEnd::observe`: `core/src/shell/exec/pipeline/collect.rs`.
- Invariants: [[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]], [[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]]. Settlement: [[internals/pipeline-collector|pipeline-collector]]. Meaning of a pipeline: [[design/pipelines|pipelines]].
