---
status: active
verified_at_commit: 9b6e395c9
verified_at_date: 2026-12-24
anchors: [ChildHandle::into_watch, Watch, Watch::reap, scan_one, outcome_from_waitid, WaitOutcome, ensure_installed, kick]
---

# One reaper owns every child wait

**One process-wide reaper owns every child wait: a subscriber receives its child's exit on a channel of its own event type and never sees a stop.**

## Context

- A shell's job is supervising children, and each OS delivers one event stream for it: `SIGCHLD` on Unix, `RegisterWaitForSingleObject` on Windows.
- A thread blocked on each child simulates `select` by hand. Every such wait then carries its own answer to who holds the child, who may signal its pid, and who reaps it; every bug is a seam between two of those answers.
- A stop is the worst seam: tracking one costs a state level, a park and a table, whether or not anything can resume it ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]).

## Decision

- **One reaper, started once.** Watching a child consumes its handle, so from then on only the watch signals or reaps it ([[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]]).
- **The subscriber names its event type.** A function given with the watch shapes the exit into what the subscriber receives: the pipeline collector's indexed stage ending, or a bare outcome for a lone waiter. No adapter thread and no shared event vocabulary stand between the reaper and the subscriber.
- **Unix.** One `SIGCHLD` handler does a single `write` to a self-pipe; it is installed without `SA_NOCLDSTOP` (a stop must wake it) and without `SA_RESTART`. The reaper's thread unblocks the signal, which ral's parent may have left blocked. The reaper thread asks each watched pid two `waitid` questions per wake:
  - `WSTOPPED | WNOHANG` is consumed and answered with `SIGCONT`, to the child and to a group of its own; see [[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]. The kill is sound because the pid just reported a stop and cannot be recycled while its watch holds it.
  - `WEXITED | WNOHANG | WNOWAIT` posts the exit once and leaves the zombie for the watch to reap. A stop must be consumed or it re-reports on every wake; an exit must not be, or the pid is free for reuse while its owner may still signal it.
  - A watch is scanned once as it is registered, since a stop or exit that preceded registration raised its `SIGCHLD` before the table knew the pid.
- **Windows.** One `RegisterWaitForSingleObject` per watched handle posts the exit. The wait is on the child's own process handle, which the watch owns and which plays the zombie's part until the watch is reaped. There are no stops.
- **Wait decoding is total.** An outcome is an exit code or a signal and nothing else; a status the decoder does not recognise reads as `Exited(255)` and never panics, and an exit code wider than a byte is masked to one.
- **Ambient causes ride the same wake.** A signal handler may not lock, so it raises its cause and writes once more to the self-pipe; the reaper's scan then forwards the cause to its listeners ([[internals/signals-and-gestures|signals-and-gestures]]). On Windows, whose console handler runs on an ordinary thread, the handler scans directly.
- **The collector is a pure step over one channel.** Every lifecycle edge of a pipeline arrives as one event, and the collector's step maps its state and that event to at most one effect for the driver to perform ([[internals/pipeline-collector|pipeline-collector]]). The reaper is the producer for externals; stage threads and the anchor's report reader post into the same channel.
- **Failure containment.** Channels are unbounded, so a slow subscriber cannot block the reaper; its loop is `catch_unwind`-wrapped and restarts after a panic, so a bug in one scan cannot stop reaping every other pid. A failed read of the wake pipe is not restarted: the write end is leaked for the life of the process, so a failure means no child can be reaped, and the process aborts after naming it on stderr.

## Rejected

- **One event vocabulary for every subscriber.** It re-creates the adapter this decision removes: the pipeline wants an indexed stage ending, a lone waiter a bare outcome, and a shared sum only moves the translation into a match arm.
- **`nix`'s `WaitStatus`.** It is a fallible conversion that rejects signals outside its enum, real-time ones among them; a reaper must accept every status the kernel can produce, so the decoder reads `rustix`'s transparent `waitid` status.
- **A waiter thread per child**, and the per-wait cancel timers, event vocabularies and settlement sums it required.

## Consequences

- An outside `kill -STOP` on a watched child is undone within one scan; an unwatched descendant stopped the same way is its group owner's.
- A single reaper is a single point of delivery and a process-global `SIGCHLD` disposition; nothing else in the process installs one.

## Where

- `core/src/process/reaper.rs`: the entry points; `reaper/unix.rs`: `scan_one`, `Watch::reap`, the self-pipe and the restart loop; `reaper/windows.rs`.
- `core/src/process/child.rs`: `ChildHandle::into_watch`.
- `core/src/process/outcome.rs`: `WaitOutcome`.
- Pinned by `exit_then_reap_pins_the_pid`, `a_sigstopped_watched_child_is_running_again_when_killed`, `two_watches_interleave`, `sigchld_restarts_nothing` and `an_exit_code_is_a_byte` in `reaper/unix.rs`.
