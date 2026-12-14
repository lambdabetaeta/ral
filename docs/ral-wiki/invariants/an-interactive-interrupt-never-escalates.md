# An interactive interrupt never escalates

**Ctrl-C or Esc requests an interrupt and never advances the force-exit count; only a delivered shutdown signal walks the ladder.**

## Why

- A frontend that drives a per-turn cancel returns to the prompt on the first press. If repeated presses ticked the counter whose third tick calls `_exit`, a stray run of Ctrl-C would kill a healthy session.
- The ladder is the last resort for a process whose cooperative delivery is wedged, so it counts real shutdown signals and nothing else.

## Where

- `request_interrupt` touches only `INTERRUPTS` (`core/src/process/cancel.rs`). `ESCALATION` is incremented only by `Disposition::Shutdown`'s handler (`core/src/process/signal/unix.rs`) and by the batch console handler (`core/src/process/signal/windows.rs`).
- The REPL and exarch install SIGINT as `Disposition::Interrupt`, and the REPL Ctrl-\ as `Abort`; a batch script's SIGINT is a `Shutdown`, so only there can repeated Ctrl-C force exit. In exarch's TUI, Esc and Ctrl-C are key events that stop a job and raise no signal.
- Pinned by `interrupt_and_abort_never_escalate` (`core/src/process/signal/unix.rs`) and `a_delivered_signal_reaches_the_faced_trunk_without_escalating` (`exarch/src/signals.rs`).

## See also

[[decisions/260706_signals-are-causes|signals are causes]], [[internals/signals-and-gestures|signals and gestures]], [[invariants/a-key-stops-a-job-never-an-agent|a key stops a job, never an agent]].
