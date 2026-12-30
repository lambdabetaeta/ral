---
status: active
verified_at_commit: 99206dd03
verified_at_date: 2026-12-29
anchors: [scan_one, Placement::input, PendingWrite, WaitOutcome]
---

# ral does not suspend

**A stopped child is resumed at once by whoever waits on it: `Stopped → SIGCONT`, one rule, for every role on every platform that has stops.** ral has no job control: no park, no job table, no `fg`, `bg`, `jobs` or `disown`, and no Ctrl-Z gate for stage threads. Background work is `spawn`, which returns a value where `bg` gives a line in `jobs`.

## Context

- Stop/continue job control answers "I started something long in the foreground and want my prompt back" on a terminal one could not open another of. exarch never suspends anything it runs, synod runs the shell in a VM, and a REPL user has `spawn`, a second window and Ctrl-C.
- The cost lies in tracking a stop, not in resuming one: a state level per stage, a park, a table and a gate, whether or not `bg` and `fg` exist as commands. The design space is therefore binary: either stops are tracked, or they do not exist here.

## Decision

- **Every stop is answered with `SIGCONT` by the wait that sees it, and posted to nobody** ([[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]). An outcome has no stop case, so no collector, pipeline or lone waiter can represent one.
- **Ctrl-Z visibly does nothing.** Clearing `VSUSP` on the tty is not enough: `vim` reads a literal `^Z` and raises `SIGTSTP` on itself regardless of the terminal's special characters, so any rule that cancels the pipeline on a stop would kill the editor on a habitual keystroke. Answering every stop with `SIGCONT` stops it, resumes it within the same wait, and it redraws. `kill -STOP` from outside is undone the same way.
- **The anchor ignores `SIGTSTP`, `SIGTTIN` and `SIGTTOU`**, so no key stops it.
- **`SIGTTIN` cannot cycle** (stop, `CONT`, re-read, stop) while nothing ral launches reads the controlling terminal from a non-foreground group. The precondition is enforced where terminal input is routed, not where the signal lands: terminal input is withheld from a child placed in a fresh session, which has no terminal. The externals of an unlent pipeline of a noninteractive ral cannot have a session each, since they share the pipeline's group, so each gives up its controlling terminal between fork and `execve` (`StageTerminal::Withheld`). One case remains: an unlent pipeline of an interactive ral, in an event hook or the rc, that reads `/dev/tty`. It keeps the terminal, to write there; each stop is answered with `SIGCONT` and the program reads again, keeping a processor busy.
- **No write outlives the frame that staged it.** Because no wait can stall on a stop, a redirect's staged write is committed or aborted when its redirect, or the pipeline that it ends, does ([[invariants/a-redirect-replaces-only-if-all-ended-well|a-redirect-replaces-only-if-all-ended-well]]).
- **Unaffected:** the terminal loan and `tcsetpgrp`, the terminal lease ([[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]), the anchor as pgid-keeper and Ctrl-C witness, cancellation with grace, thread stages ([[decisions/260902_stages-are-threads|stages-are-threads]]) and the collector's fold ([[internals/pipeline-execution|pipeline-execution]]).

## Rejected

- **Tracking stops** (a park, a job table, a gate): the cost above, paid whether or not `fg` exists.
- **Freeze and unfreeze to the foreground** as a minimal `fg`: it buys back the gate and the levels. It stays the fallback shape if real use demands `fg`.
- **Cancelling the pipeline on a stop:** it kills any program that stops itself on `^Z`.

## Consequences

- A user who wants `fg` uses `spawn` for work meant to run in the background from the start, and Ctrl-C then a re-run under `spawn` for work that was not.
- A program that must be stopped, such as a debugger target, is `spawn`ed and inspected from outside ral.
- Windows has no stops and no process groups in the Unix sense, so several `cfg(unix)` branches have no Windows counterpart.

## Where

- `core/src/process/reaper/unix.rs`: `scan_one`; `core/src/process/fork.rs`: `reap`, `resume_stopped`.
- `core/src/shell/exec/pipeline/anchor.rs`: the anchor's ignored signals.
- `core/src/process/terminal/job_control.rs`: `Placement::input`.
- `core/src/shell/exec/redirect.rs`: `PendingWrite`.
- Pinned by `wait_revives_an_ownerless_sigstopped_child` in `core/src/shell/exec/pipeline/collect/tests.rs` and `a_sigstopped_watched_child_is_running_again_when_killed` in `reaper/unix.rs`.

See [[internals/cancellation|cancellation]] and `docs/SPEC.md` §11.6.
