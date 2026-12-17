# A watched pid is reaped only by its watch

**Once a child is watched only its watch may signal or reap it, and exits are observed without reaping, so no signal ever reaches a recycled pid.**

- `ChildHandle::into_watch` is the only route from a spawned child to a `Watch`, and it consumes the handle, so no later `wait` on that pid is writable behind the reaper's back.
- `Watch::signal`, `kill` and `reap` (and its drop, which reaps) are the only ways to act on a watched pid.
- The reaper observes an exit with `WEXITED | WNOHANG | WNOWAIT`: the pid stays a zombie, and so allocated, until its watch reaps it. On Windows the open process handle plays the zombie's part.

## Why

A bare pid held outside a watch is racy against reuse: a signal sent after the child was reaped could land on a stranger. Keeping the zombie until the one holder of the pid says otherwise makes the number name this child for as long as anything can use it. The reaper's own `SIGCONT` to a stopped child is sound for the same reason ([[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]).

## Where

- `ChildHandle::into_watch` (`core/src/process/child.rs`); `Watch::{signal, kill, reap}` and `scan_one` (`core/src/process/reaper/unix.rs`, `windows.rs`).
- Pinned by `exit_then_reap_pins_the_pid` in `reaper/unix.rs`: `kill(pid, 0)` still succeeds between the posted exit and `reap`.

## See also

[[decisions/260904_one-reaper-one-fold|one-reaper-one-fold]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]].
