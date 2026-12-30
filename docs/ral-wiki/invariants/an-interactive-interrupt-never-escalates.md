# An interactive interrupt never escalates

**An interactive Ctrl-C or Esc never advances the force-exit count: each host names the signals that end it, and only those are counted.**

## Why

- A frontend that drives a per-turn cancel returns to the prompt on the first press. If repeated presses ticked the counter whose third tick calls `_exit`, a stray run of Ctrl-C would kill a healthy session.
- The third signal's exit is the last resort for a process that no longer reads its scopes, so it counts signals that are to end it and nothing else.

## Where

- `heard` counts only a signal whose cause is in the `ending` given to `hear_signals` (`core/src/process/signal.rs`).
- The REPL and exarch count no interrupt; a script does, so only there can repeated Ctrl-C force exit. In exarch's TUI, Esc and Ctrl-C are key events that stop a job and raise no signal.
- Pinned by `only_the_ending_signals_count` (`core/src/process/signal.rs`).

## See also

[[internals/signals-and-gestures|signals and gestures]], [[invariants/a-key-stops-a-job-never-an-agent|a key stops a job, never an agent]].
