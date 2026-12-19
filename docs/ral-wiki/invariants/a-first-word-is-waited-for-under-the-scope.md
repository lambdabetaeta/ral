# A first word is waited for under the scope

**Every parent-side wait on a launch's report polls the run's scope every slice, so a stop ends it and no silent program can hang the shell.** The wait is never a blocking read.

## Why

On Linux a program can stop its supervisor before it says `started`, leaving the report open and silent. A blocked read would then never reach the scope's poll, and neither Ctrl-C nor a deadline could end it. On Unix this is the one wait in the start that a program can prolong, so it is the one that must be cancellable. Windows' start has no report; its waits are the stamps, which poll the same scope. A stop ends the wait with `Stopped`, and what becomes of the child is [[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]]; a detached launch waits under the same scope but its survivor is left alone.

## Where

- `ReportReader::awaited` (`core/src/process/report.rs`) loops: `Scope::poll`, then `io::poll_slice`. `ReportReader::first` and `ReportReader::group` both wait through it.
- Pinned by `a_stop_ends_the_wait_on_an_open_silent_report` and `a_wait_for_a_group_ends_as_a_wait_for_a_start_does` (`core/src/process/report.rs`) and `no_program_runs_when_cancelled_before_the_group_is_handed_over` (`core/src/process/launch/identity_tests.rs`).

## See also

[[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]], [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]], [[internals/cancellation|cancellation]], [[internals/an-external-end-to-end|an-external-end-to-end]].
