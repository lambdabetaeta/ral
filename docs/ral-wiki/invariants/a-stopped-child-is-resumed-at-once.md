# A stopped child is resumed at once

**Every child that stops is resumed, watched or not, and nobody learns that it stopped.**

## Why

ral has no job control, so nothing in it could resume a stopped child later ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). To track a stop would nevertheless cost a state for every stage, a place to park the pipeline, and a table to find it in. Instead, a stop is undone where it is first seen, and an outcome is either an exit or a death by signal: no collector needs a case for anything else. The reaper resumes every child of the process, since one may stop between `fork` and `execve`: nobody knows its pid yet, std's spawn waits for its `execve` without end, and a cancel cannot end that wait. So the reaper runs before any command is spawned, and a refusal of its thread refuses the launch. The signal is sound because the child has not been reaped, and hence its pid cannot name another process ([[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]]). A child that nobody watches may be killed and reaped by another thread in the moment between the look and the signal; a process that had its number by then, and its group, would get a `SIGCONT` it does not need, and nothing more.

## Where

- `resume_stopped` and `reap` in `core/src/process/fork.rs`; `spawn_lock::{wait, status, output}` in `core/src/process/spawn_lock.rs`; `login_env::collect` in `core/src/host/login_env.rs`; `ensure_installed` and `resume_stopped_children` in `core/src/process/reaper/unix.rs`; `WaitOutcome` in `core/src/process/outcome.rs`; the anchor's ignored signals in `core/src/shell/exec/pipeline/anchor.rs`.
- Pinned in `reaper/unix.rs` by `a_sigstopped_watched_child_is_running_again_when_killed`, `a_sigstopped_watched_group_resumes_leader_and_grandchild`, `reap_resumes_a_sigstopped_unwatched_child` and `a_child_stopped_before_its_execve_is_resumed`; in `spawn_lock.rs` by `stopped_children_are_resumed_by_status_and_output`; and in `core/src/shell/exec/pipeline/collect/tests.rs` by `wait_revives_an_ownerless_sigstopped_child`.

## See also

[[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]], [[internals/pipeline-collector|pipeline-collector]].
