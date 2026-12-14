# A launch failure is the program's only when its own execve or CreateProcessW failed

**A launch failure is the program's only when the program's own `execve` or `CreateProcessW` failed; blame is decided by where the failure arose, never by the `errno` it carries.** Everything else that goes wrong in a launch is ral's, and a stop is the run's.

## Why

An error blames a subject: `prog: permission denied` accuses `prog`. A join into a process group that is gone, or a working directory deleted under the child, would accuse a program that was never started, and a host without `bwrap` would read as a grant that denies everything. The same `EACCES` is the program's at its `execve` and ral's at its `setpgid`. So a launch returns one of three cases, `Unstarted::Program`, `Unstarted::Refused` or `Unstarted::Stopped`, and ral's refusals are typed `LaunchFailure` records that name the step that failed, never an `io::Error` standing in for one.

## Where

- **`Program::unstarted`** (`core/src/shell/exec/command.rs`) is the one conversion of `Unstarted` to the run's error: `Refused` and `Stopped` pass through; only `Program` becomes a process failure. The typed refusals are `core/src/fact/error/launch.rs`.
- **Unconfined arm: the mark.** The last pre-exec step of every Unix spawn writes one byte on a close-on-exec socketpair (`spawn_with_pgid_after`, `core/src/process/group/unix.rs`); after a failed spawn the parent reads it without waiting (`attributed`). Present, the `execve` failed (`SpawnError::Exec`); absent, a step of ral's own did (`SpawnError::Prepare`); a mark that could not be set up is `SpawnError::Setup`. A step registered after the mark would be blamed on the program. `fork` (`core/src/process/launch.rs`) maps `Exec` to `Program`, unless the image is a launcher standing in the program's place, whose failure is `Refused`. `detach` forks again before the mark, so only the grandchild writes it.
- **Confined arm: the trampoline's report.** `unstarted(errno)` is written only for the program's own `execve`; every other failure of the trampoline is `refused` ([[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]]). On Windows only `CreateProcessW`'s own error is `Program`; a batch image, a NUL in an argument and a Job Object that will not take the child are `Refused`.
- **Pinned by** `a_join_into_a_group_nobody_leads_is_ral_s_failure` and `a_missing_program_is_the_program_s_failure` (`core/src/process/group/unix.rs`), `an_envelopes_failed_exec_is_refused_kept_and_detached`, `an_envelopes_unstarted_report_preserves_the_programs_errno_kept_and_detached` and `a_nonexistent_cwd_is_spawn_before_setup_not_stdio_or_program_failure` (`core/src/process/launch/regression_tests.rs`), `a_file_that_cannot_die_with_its_supervisor_is_ours_not_the_programs` (`core/src/authority/sandbox/warrant/trampoline.rs`) and `only_create_process_s_failure_is_the_program_s` (`core/src/process/launch/windows/tests.rs`).

## See also

[[internals/an-external-end-to-end|an-external-end-to-end]] (how each case reads), [[invariants/a-supervisor-never-execs|a-supervisor-never-execs]], [[design/exec|exec]].
