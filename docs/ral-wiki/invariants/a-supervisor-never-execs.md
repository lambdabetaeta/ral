# A supervisor never execs

**On Linux the trampoline never execs the program: it spawns or forks it, outlives the group's signals, waits, and reports the exact wait status.** A bundled tool is forked, not run in the trampoline's own process, because a tool may itself `execve` (`env`) and close the report untold.

## Why

Under the envelope bwrap folds a payload's death into an exit status of `128 + n`, which cannot tell `signaled 11` from `exit 139`. Only a process that waits for the program can say what happened to it, and only if it outlives the program and the signals sent to the payload's group. macOS keeps `execve` in place, where the program keeps the trampoline's pid and its wait status is exact. The choice is [[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]].

## Where

`core/src/authority/sandbox/warrant/trampoline.rs`:

- `outlive_group_signals` gives each of `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGQUIT` a no-op handler, keeping a disposition inherited as ignored, so the supervisor survives a signal to the payload's whole group and can still report; only `SIGKILL` ends it.
- `start_file` spawns the program and `start_tool` forks the bundled tool; neither is an `execve` of the trampoline.
- `supervise` writes `started`, reaps the program, writes `ended` with the exact status and exits with its code, or `128 + n` for a death by signal `n`.
- Pinned by `a_confined_programs_signal_death_is_reported_as_one`, `a_confined_programs_exit_of_128_plus_n_is_an_exit` and `a_confined_tools_exec_of_a_program_exiting_128_plus_n_is_an_exit` (`core/src/authority/sandbox/linux/tests/spawn.rs`).

Note: the trampoline starts no thread before the tool's fork (`SAFETY` comments in `start_tool` and `supervise`), so Landlock's `restrict_self`, which binds only the calling thread, confines the whole process.

## See also

How a supervisor's death is read is [[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]; what a bwrap parent-death tie does and does not reach is [[related/process-lifetime-domains|process-lifetime-domains]]; the report's writer is [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]]; the envelope is [[internals/linux-envelope|linux-envelope]].
