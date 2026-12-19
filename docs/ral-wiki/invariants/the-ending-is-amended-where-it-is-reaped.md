# The ending is amended where it is reaped

**A confined child's reaped outcome is amended by its testimony in `ChildHandle::into_watch`, before any consumer sees it.** Nothing downstream corrects an ending: the collector, the standalone wait and `ending` all read an outcome that is already what happened.

- **On Linux the outcome is the supervisor's word.** A recorded `ended(status)` is the exact status: `Exited(code)` or `Signaled(n)`.
- **No record plus an exit of `128 + n` is `Signaled(n)`**, when `n` is a real signal. `Signal::of_status` is bounded to `1..=SIGRTMAX`, so an envelope's `exit 200` is an exit, not a death by signal 72.
- **Only the supervisor's own death leaves no record.** The supervisor writes `ended` before it exits, so a silent report under an envelope that exited `128 + n` is the supervisor killed by `n` (`SIGKILL` to the group is the case). Any other exit with no record stays as it is.
- **The report is read as final, without waiting.** The amendment runs on the reaper's thread, which must never block, so it drains what is buffered and reads that. Why nothing more can arrive is [[internals/linux-envelope|linux-envelope]]'s.
- **macOS needs none.** The program replaced the trampoline, and its status is the child's own.

## Why

An ending read in several places is decided in several places. One amendment at the point where the child is reaped means a stop, a failure and an audit record all describe the same death, and no consumer ever sees bwrap's folded `128 + n` as an exit the program chose.

## Where

`ChildHandle::into_watch` (`core/src/process/child.rs`) applies `ReportReader::amend` (`core/src/process/report.rs`). Pinned by `a_stray_writer_cannot_hide_a_supervisors_death` (`core/src/authority/sandbox/linux/tests/spawn.rs`), `a_confined_programs_signal_death_is_reported_as_one` and `a_confined_programs_exit_of_128_plus_n_is_an_exit` (same file) and `an_end_is_amended_by_what_was_told_and_never_waited_for` (`core/src/process/report.rs`).

## See also

[[invariants/a-supervisor-never-execs|a-supervisor-never-execs]], [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]], [[internals/an-external-end-to-end|an-external-end-to-end]].
