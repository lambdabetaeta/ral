# A stopped child is resumed at once

**A child that stops is resumed by whoever waits on it, and nobody else learns that it stopped.**

There are two ways to wait: the reaper's scan, for a watched child, and a blocking `reap`, for one that ral forks and waits on directly. Both answer a stop with `SIGCONT`. The signal goes to the child and, if the child is in a process group other than ral's, to that group as well: a stop usually strikes a whole group, as Ctrl-Z does, and a child resumed alone might wait for ever on a descendant that is still stopped. If the child shares ral's own group then only the child is resumed, as that group is never signalled whole.

The pipeline anchor ignores the three stop signals of the terminal, so only `SIGSTOP` can stop it. Windows has no stops.

## Why

ral has no job control, so nothing in it could resume a stopped child later ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). To track a stop would nevertheless cost a state for every stage, a place to park the pipeline, and a table to find it in. Instead, a stop is undone where it is first seen, and an outcome is either an exit or a death by signal: no collector needs a case for anything else. The signal is sound because the child has not been reaped, and hence its pid cannot name another process ([[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]]).

## Where

- `resume_stopped` and `reap` in `core/src/process/fork.rs`; `scan_one` in `core/src/process/reaper/unix.rs`; `WaitOutcome` in `core/src/process/outcome.rs`; the anchor's ignored signals in `core/src/shell/exec/pipeline/anchor.rs`.
- Pinned in `reaper/unix.rs` by `a_sigstopped_watched_child_is_running_again_when_killed`, `a_sigstopped_watched_group_resumes_leader_and_grandchild` and `reap_resumes_a_sigstopped_unwatched_child`; and in `core/src/shell/exec/pipeline/collect/tests.rs` by `wait_revives_an_ownerless_sigstopped_child`.

## See also

[[decisions/260904_one-reaper-one-fold|one-reaper-one-fold]], [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]], [[internals/pipeline-collector|pipeline-collector]].
