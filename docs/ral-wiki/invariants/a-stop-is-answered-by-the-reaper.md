# A stop is answered by the reaper

**Every stopped child is resumed by the reaper's own scan, and no subscriber ever observes a stop.**

- `scan_one` consumes a `WSTOPPED | WNOHANG` report and sends `SIGCONT` to the pid at once; it posts nothing for it. `WaitOutcome` has only `Exited` and `Signaled`, so no subscriber can represent a stop.
- A stop caused from outside, `kill -STOP` included, is undone within one scan.
- The pipeline anchor ignores `SIGTSTP`, `SIGTTIN` and `SIGTTOU`, so it never stops and is never in need of the rule.
- Windows has no stops.

## Why

Tracking a stop costs a state level, a park and a table whether or not anything can resume it, and ral has no job control to resume one ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). One arm in one place, sound because the stopped pid is alive and held by its watch ([[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]]), leaves every collector without a stop case.

## Where

- `scan_one` in `core/src/process/reaper/unix.rs`; the anchor's ignored signals in `core/src/shell/exec/pipeline/anchor.rs`; `WaitOutcome` in `core/src/process/outcome.rs`.
- Pinned by `a_sigstopped_watched_child_is_running_again_when_killed` (`reaper/unix.rs`) and `wait_revives_an_ownerless_sigstopped_child` (`core/src/shell/exec/pipeline/collect/tests.rs`).

## See also

[[decisions/260904_one-reaper-one-fold|one-reaper-one-fold]], [[internals/pipeline-collector|pipeline-collector]].
