---
status: active
amended_by: [decisions/260903_ral-does-not-suspend, decisions/260905_one-delivery-path]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [StageLaunch, launch_thread_stage, ThreadStage, PipelineGroup, AnchorProcess, spawn_stage, cloexec_pipe, Sink]
---

# Stages are threads

**A ral-written pipeline stage is an OS thread running the evaluator over a cloned shell; only an external command is a process, and every external in a pipeline, however deeply nested, lives in one process group the shell is not a member of.**

## Context

- The pipe is the operating system's: stages are connected by kernel pipes, so whether a stage is a thread or a process is invisible to its neighbours ([[design/pipelines|pipelines]]).
- A ral stage run as a re-exec'd helper process pays a ral boot per stage, receives its work over a wire that can carry no live handle, and makes the frame pair a second evaluator entry beside the in-process one.

## Decision

- **A stage's shell is a child shell built on the spawning thread.** It inherits scope, context, Σ, builtin table and sources, and nothing else; its control counters are fresh, since a stage continues no call stack. The thread runs the closure captured at resolve time on an 8 MiB stack. Because the thread shares the run, a captured live handle is still the run's own.
- **Resolve fixes each stage's launch.** An external with no redirect and no byte-capturing audit is a direct process; every other stage is a thread. A redirect swaps sinks on a shell's streams and a capture tees them, and a direct stage has no shell.
- **One anchor per owning pipeline, alive for its whole life, is the group's pin and witness.** It is spawned, as a role of ral's own binary, before any stage exists, so a later stage's `setpgid` join always has a live target. The shell is not a member of the group, so while the terminal is lent it never hears the tty's Ctrl-C; the anchor catches the termination signals and reports each by number, and the collector reads them as the key ([[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]]). The anchor ignores the stop signals, so it never stops ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]).
- **A pipeline launched inside a stage joins the outer group and owns nothing.** It installs no anchor, claims no terminal and may not signal the group; only the owning, top-level collector does ([[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]).
- **A dead edge stops a stage thread; it never kills the shell.** A pipe sink writes in slices that poll the writer's scope. The collector holds each interior edge's read end, so no `EPIPE` reaches a thread of the shell, where the default `SIGPIPE` would end it; a write to a dead edge stops that stage ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
- **A thread never reads the controlling terminal.** The foreground belongs to the externals' group, so a read from a shell thread would raise `SIGTTIN` against the shell. A stage's terminal stdin is offered to its externals only; ral builtins refuse it, and where terminal input is withheld it reads empty.
- **One lock closes the Apple fork and `CLOEXEC` race.** Apple has no `pipe2` or `SOCK_CLOEXEC`, so a fork on another thread between a descriptor's creation and its `FD_CLOEXEC` would leak it into the child. Every spawn takes the exclusive side of a process-wide `RwLock` and every non-atomic descriptor creation the shared side; callers wait for a child outside the lock, so a child's lifetime never holds it ([[invariants/a-child-inherits-only-named-handles|a-child-inherits-only-named-handles]]).

## Rejected

- **A re-exec'd helper per ral stage** with a request/response frame pair: a boot per stage, no live handles across it, and a second evaluator entry.
- **Stages as processes only when they hold a terminal:** the foreground is claimed before any stage spawns, so a direct external needs no helper to hand it off.

## Consequences

- A pipeline pays no ral boot per ral-written stage: measured, the saving grows with the stage count, and a program with no pipeline is unchanged.
- A stage panic unwinds that stage's thread alone and ends it as a panic ending that folds like any other stage failure. A Rust stack overflow is not an unwind and aborts the process, as it does for a `spawn` worker; the machine's frame cap bounds ral-level recursion.
- Dependencies that spawn outside the Apple lock stay a residual risk: `crossterm`'s `tput` fallback, `open`, `rfd`'s `zenity` and `grep-cli`'s decompression commands. None can be locked without vendoring.

## Where

- `core/src/shell/exec/pipeline/resolve.rs`: `StageLaunch`; `thread.rs`: `launch_thread_stage`, `ThreadStage`; `group.rs`: `PipelineGroup`, `AnchorProcess`; `anchor.rs`: the anchor's role.
- `core/src/shell/runtime/state/inherit.rs`: the child shell and `spawn_stage`.
- `core/src/io/sink.rs`: `Sink::Pipe`.
- `core/src/process/spawn_lock.rs`: `spawn`, `cloexec_pipe`, `cloexec_socketpair`.

See [[internals/pipeline-execution|pipeline-execution]].
