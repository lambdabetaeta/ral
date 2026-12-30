# A stopped child is resumed at once

**A child that stops is resumed by whoever waits on it, and nobody else learns that it stopped.**

## Why

ral has no job control, so nothing in it could resume a stopped child later ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). To track a stop would nevertheless cost a state for every stage, a place to park the pipeline, and a table to find it in. Instead, a stop is undone where it is first seen, and an outcome is either an exit or a death by signal: no collector needs a case for anything else. The reaper resumes what is watched, and besides it a child stopped between `fork` and `execve`: nobody knows its pid yet, std's spawn waits for its `execve` without end, and a cancel cannot end that wait. `setpgid` tells it from others, as it is refused to a parent whose child has run a program or has left for a session of its own, where no terminal stops it. Any other child, such as the `ssh` of a [[design/places|place]], stays paused for whoever paused it. So the reaper runs before any command is spawned, and a refusal of its thread refuses the launch. The signal is sound because the child has not been reaped, and hence its pid cannot name another process ([[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]]). A child stopped before its `execve` may be killed and reaped by the thread that spawns it in the moment between the look and the signal; a process that had its number by then, and its group, would get a `SIGCONT` it does not need, and nothing more.

## Where

- `resume_stopped` and `reap` in `core/src/process/fork.rs`; `spawn_lock::{wait, status}` in `core/src/process/spawn_lock.rs`; `login_env::collect` in `core/src/host/login_env.rs`; `ensure_installed`, `scan_one` and `resume_before_execve` in `core/src/process/reaper/unix.rs`; `WaitOutcome` in `core/src/process/outcome.rs`; the anchor's ignored signals in `core/src/shell/exec/pipeline/anchor.rs`.
- Pinned in `reaper/unix.rs` by `a_sigstopped_watched_child_is_running_again_when_killed`, `a_sigstopped_watched_group_resumes_leader_and_grandchild`, `reap_resumes_a_sigstopped_unwatched_child` and `a_child_stopped_before_its_execve_is_resumed`; in `spawn_lock.rs` by `a_stopped_child_is_resumed_by_status`; in `exarch/tests/integration/place.rs` by `a_frozen_link_loses_nothing`, whose link stays paused; and in `core/src/shell/exec/pipeline/collect/tests.rs` by `wait_revives_an_ownerless_sigstopped_child`.

## See also

[[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]], [[internals/pipeline-collector|pipeline-collector]].
