# A supervisor never execs

**On Linux, and on macOS for a program with a private terminal, the trampoline never execs the program: it spawns or forks it, outlives the group's signals, waits, and reports the exact wait status.** A bundled tool is forked, not run in the trampoline's own process, because a tool may itself `execve` (`env`) and close the report untold.

## Why

Under the envelope bwrap folds a payload's death into an exit status of `128 + n`, which cannot tell `signaled 11` from `exit 139`. Only a process that waits for the program can say what happened to it, and only if it outlives the program and the signals sent to the payload's group. macOS has no envelope, so a program without a terminal takes the trampoline's place, keeps its pid, and its wait status is exact. One with a terminal is supervised there too: the terminal is revoked when the leader of its session exits, and ral must first look at what was typed and not read ([[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]). The choice is [[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]].

## Where

`core/src/authority/sandbox/warrant/trampoline.rs`:

- `outlive_group_signals` gives each of `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGQUIT` a handler, keeping a disposition inherited as ignored, so the supervisor survives a signal to the payload's whole group and can still report; only `SIGKILL` ends it.
- That handler (`heard`) passes the signal on to a program that has left the group, and to the group it leads now, since ral signals the supervisor's; so a program is asked to end before it is killed, wherever it went. It passes on each `SIGHUP`, because the kernel tells of a closed terminal the session's leader alone, which the program would have been. The thread that runs it is the only one that reaps, so a program that `waitid` still finds has its own pid.
- `start_file` spawns the program and `start_tool` forks the bundled tool; neither is an `execve` of the trampoline.
- `supervise` writes `started` with the program's pid, reaps the program, writes `ended` with the exact status and exits with its code, or `128 + n` for a death by signal `n`.
- Pinned by `a_confined_programs_end_is_reported_as_it_was`, for a host file and a bundled tool that execs another program, (`core/src/authority/sandbox/linux/tests/spawn.rs`).

- macOS has no parent-death signal (`die_with`), so ral stands in for it: a supervisor that died without an `ended` was killed, and ral then kills the program, and the group it may lead, by the pid that `started` named (`ReportReader::amend`). So a cancellation ends the program itself even where it has left the group, by `SIGKILL` at the latest. The pid is no stranger's: `ended` is said as soon as the program is reaped, and XNU gives pids out in turn. What the program forked and sent away can live on, as it always could. So can a program that starts a session of its own at once, if the launch is cancelled before ral has read `started`.

Note: the trampoline starts no thread before the tool's fork (`SAFETY` comments in `start_tool` and `supervise`), so Landlock's `restrict_self`, which binds only the calling thread, confines the whole process.

## See also

How a supervisor's death is read is [[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]; what a bwrap parent-death tie does and does not reach is [[related/process-lifetime-domains|process-lifetime-domains]]; the report's writer is [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]]; the envelope is [[internals/linux-envelope|linux-envelope]].
