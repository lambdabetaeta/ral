---
status: active
verified_at_commit: 9d8a10b1e
verified_at_date: 2026-12-19
anchors: [Confined, supervise, start_file, start_tool, SetupStatus, outlive_group_signals, die_with, StartupReporter, ExitReporter, ReportReader, serve_warrant, WrappedLaunch::jailed]
---

# The trampoline is a supervisor

**On Linux the trampoline supervises the program and reports its exact wait status, inside bwrap on a host or under the jail in a guest; on macOS it becomes a program that has no terminal, and supervises one that has.** A confined program's reported ending is therefore what happened to it on both platforms, and a confined program that cannot start is `not-found` or `not-runnable`, as an unconfined one is, never `exited 127` or `exited 126`.

## Context

- **bwrap folds the payload's death into an exit status.** A payload killed by signal `n` is exit `128 + n` to the parent, so a confined `SIGSEGV` and `exit 139` would be the same ending.
- **A trampoline that `execve`s has no after.** Becoming the program leaves no process to say how it ended, and none to say that it could not start; a word on stderr and an exit of 127 or 126 would be read as the program's own status.
- **A process that waits can say both.** Spawning the program, the trampoline learns the `execve`'s `errno` itself; waiting, it learns the exact status. One channel carries both to the parent: the report ([[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]]).
- **macOS has no envelope to fold anything.** There a program without a terminal replaces the trampoline and keeps its pid; the wait status is exact, and the report says only `unstarted` or, by its writer closing at the `execve`, that the program started. One with a private terminal is supervised since 26 December 2026, for another reason: XNU revokes the terminal with the leader of its session, and ral must first look at what was typed and never read ([[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]).

## Decision

- **The role is the same binary**, `ral --warrant`, not a sibling helper ([[invariants/ral-is-one-executable|ral-is-one-executable]]).
- **The supervisor never execs** ([[invariants/a-supervisor-never-execs|a-supervisor-never-execs]]). A bundled tool is forked, never run in process under it: a tool may itself `execve` (`env`), which would close the report untold.
- **The ending is amended where the child is reaped.** The report amends the reaped outcome before any consumer sees it ([[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]).
- **A launch's failures are blamed by position.** The trampoline's records are `refused`, `unstarted(errno)`, `group` (a kept launch), `started` and `ended`, mapping onto ral's refusal and the program's own failure to start. It says `started` only after the program's child has begun: the child reports on a close-on-exec pipe whether its own setup (dying with its supervisor, and for a bundled tool the signal reset) succeeded. A failed fork, a failed setup or a child dead before it began is `refused`, and only the program's own `execve` error is `unstarted`. A failure that is not the program's is never reported as the program's ([[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]).

## Rejected

- **A trampoline that execs on Linux**, as on macOS without a terminal: its wait status is bwrap's folded one, and it can report no failure to start.
- **Running a bundled tool in the supervisor's own process**: a tool that execs closes the report before `ended` is written.

## Consequences

- One supervisor per projected command on Linux, and on macOS per confined command that has a terminal. On a host it is in the envelope's session. In a guest it leads a fresh process group and hands it over when ral keeps the launch.
- If the supervisor dies without reporting, the parent reads its death from the wait status, unfolding bwrap's `128 + n` on a host. On Linux the program is set to die with its supervisor; macOS has no such tie, and ral kills it instead. A kept bwrap launch ties the supervisor to ral through the wrapper's parent-death rule; a surrendered one does not.
- A supervisor is a place a program can stop. A program that stops itself can stop its supervisor before it says `started`, so the parent's wait for that word is a cancellable one ([[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]]).

## Where

`core/src/authority/sandbox/warrant/trampoline.rs` (`serve_warrant`, `Confined::run`, `start_file`, `start_tool`, `supervise`, `tool_child`, `begin`, `outlive_group_signals`, `die_with`), `core/src/process/launch/wrapper.rs` (`WrappedLaunch::jailed`), `core/src/process/report.rs` (`ReportReader`, `StartupReporter`, `ExitReporter`, `Record`), `core/src/process/fork.rs` (`fork`, `reap`), `core/src/process/child.rs` (`ChildHandle::into_watch`). The narrative is [[internals/an-external-end-to-end|an-external-end-to-end]] and [[internals/confined-launch|confined-launch]].
