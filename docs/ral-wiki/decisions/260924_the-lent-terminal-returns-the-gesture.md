---
status: active
verified_at_commit: 1a05dbbd7
verified_at_date: 2026-12-26
anchors: [TerminalSnapshot, KeyWatcher, TerminalGuard::reported_cause, WaitOutcome::cancelled_by, Placement::command]
---

# The lent terminal returns the gesture

**Only a terminal ral lent can report a key pressed on it; no death mints a cancellation cause.**

## Context

- Reading every death by `SIGINT`, `SIGQUIT` or `SIGHUP` as that key's cause, whoever sent it, mints a cancellation off no scope: reported but never raised, so `attempt { sleep 100 }; echo next` prints `next` after Ctrl-C.
- Made sticky, the same rule lets a child defeat its caller's `try` by killing itself.

## Decision

- **Classification.** A death is a cancellation iff it is by a signal of a cause in force: its grace signal, its key, the final kill ([[invariants/a-death-is-a-cancellation-only-by-its-causes-signal|a-death-is-a-cancellation-only-by-its-causes-signal]]). No death mints a cause.
- **The loan.** A loan is one lending of the session's lease to a group for a run, and it alone can read a signal as a key. A lone command's loan hears the key from the command's death at reclaim; a pipeline's hears it from the anchor's raw report, and its reports are read out before the pipeline is settled. A key at a confined command's private terminal is heard as a lone command's is, by the death, in a pipeline too ([[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]). A heard key strikes the run's home scope at once, so the run is cancelled and `try` cannot recover it. A lent `SIGQUIT` or `SIGHUP` lands there too: Ctrl-\ ends the job and the session lives ([[internals/signals-and-gestures|signals-and-gestures]]).
- **Windows shares its console.** A loan there only restores console modes, and no signal names a key, so a `STATUS_CONTROL_C_EXIT` death is the interrupt's only while the interrupt is in force.
- **One placement decision** answers where a lone command's child lands and whether the terminal is lent to it. It becomes, once, the group the collector holds and the hold that carries the loan; each party holds the fact that answers its own question.

## Rejected

- **ral keeps its own pgid for lone children**, so ral hears Ctrl-C itself. Installing a key watcher there would take Ctrl-C from a program that interprets it itself, such as an editor, a REPL or `less`.
- **A seat enum** recording where each child sits and read by every consumer: nobody needs the whole fact, only the loan, the group or the input policy that answers their question.
- **An anchor for every lent command, a lone one too**, so that there is one way to lend. A key pressed after a lone command's exit and before ral has the terminal back goes to a group that holds only a zombie, and is lost; an anchor would hear it. Interactive bash loses the same keys: the first Ctrl-C ends an endless loop of `/bin/true` in some 47 of 60 tries in either. Against it: `^true` takes 1.3 ms, 3.5 with ral re-executed as the anchor and 2.3 with a bare fork of it. Few lines would go, for Windows and commands that are lent nothing keep the lone way, and the anchor would need a second policy, since a lone `python3` or `less` handles Ctrl-C and must live.

## Consequences

- A child's own `kill -INT $$` is its own failure (`` `signaled 2 ``) unless the terminal is lent to it; a lent tenant's `kill -INT $$` is the documented way a program hands the key back.
- A command that catches the key and carries on, or exits, has handled it; a pipeline hears the key whatever its stages do with it, unless it was pressed at its last stage's private terminal.
- An external inside a stage body may report `` `signaled 2 `` for the key its pipeline heard: its waiter reads its scope as the reaper posts its death, racing the anchor's report. The exit is 130 and the frame is struck either way; only a direct stage settles under the terminal's reported cause.
- A failing verdict still outranks the struck frame in what a pipeline reports. The anchor's own death reads `` `cancelled `terminated ``, and a key landing before the anchor's handler is installed is that death, not a key: the one Ctrl-C `try` can still absorb.

## Where

- `core/src/process/terminal/loan.rs`: `TerminalGuard::reclaim`; `terminal/keys.rs`: `KeyWatcher`; `process/signal/unix.rs`: `terminal_cancel_cause`.
- `core/src/process/outcome.rs`: `WaitOutcome::cancelled_by`.
- `core/src/process/terminal/job_control.rs`: `Placement::command`; `core/src/shell/exec/pipeline/group.rs`: `read_anchor_reports`.
- Pinned by `a_terminal_signal_cancels_the_run_and_keeps_the_strongest_cause` and, on Windows, `a_console_death_reports_no_cancellation` in `terminal/keys.rs`.

See [[internals/cancellation|cancellation]], [[internals/pipeline-execution|pipeline-execution]], [[decisions/260905_one-delivery-path|one-delivery-path]] and [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]].
