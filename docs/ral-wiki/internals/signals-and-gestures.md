---
verified_at_commit: 6c80b6314
verified_at_date: 2026-12-29
anchors: [Disposition, install, ESCALATION, forward_ambient, Ambient, request_interrupt, request_root_cancel, ControlSender::hear, interrupt_epoch, TERMINAL_CANCEL_SIGNALS, terminal_cancel_cause]
---

# Signals and gestures

**A signal or key only raises a cause on the one cancellation order; hosts forward ambient causes to the scopes they face, and only the third shutdown signal since the last acknowledgment forces exit.** What a cause does once raised is [[internals/cancellation|cancellation]]; this page is how a signal or key becomes one, and what each host does with it ([[invariants/a-signal-only-raises-a-cause|a-signal-only-raises-a-cause]]).

## Ambient causes

A signal handler holds no `Shell` and no scope and must not lock, so it raises one of two process-lifetime causes on a `static`, and a host thread hears it off signal context.

- **Shutdown is absolute.** `request_root_cancel(cause)` is one `fetch_max` on the requested root cause, a `RootCause` (`Cancelled`, `Terminated` or `Aborted`, each encoded as its `CancelCause`, so the strongest is kept). Once raised it holds for every listener forever, so a SIGTERM delivered before a host listens still reaches it.
- **An interrupt is temporal.** `request_interrupt()` ticks a counter; a listener hears only interrupts raised after it registered, which were aimed at the run in flight then.
- **No scope folds either.** `forward_ambient` hands a host thread each cause as it lands, as an `Ambient` (`Interrupt` or `Root(cause)`); the handlers stay async-signal-safe and the reaper's wake runs the scan.
- **A dispatch is born at an instant.** Forwarding lags the key, so the dispatch in flight when an interrupt arrives need not be the one in flight when it was struck. `ControlSender::aim` samples `interrupt_epoch` as each dispatch is sent, and `hear` strikes `Strike(id, Interrupted)` only if the epoch has moved since, so a Ctrl-C at an idle prompt never lands on the next line. A key-driven `interrupt()` names whatever is in flight now. The engine strikes only the id named, and foretells a strike that overtook its dispatch, so a late interrupt finds a stale id and strikes nothing.

What each host does with an ambient cause:

- **ral (REPL, batch):** one `ControlSender` per session hears every cause. A root cause becomes `Control::End(cause)`, which cancels the session scope; an interrupt becomes `Control::Strike(id, Interrupted)` for the dispatch in flight.
- **exarch:** `signals::face` forwards an interrupt to every live root's current job and a root cause to the fleet's end, so every owner and dispatch observes the same cause.
- **A socket engine** hears only its own process's shutdown; an interrupt is aimed by the front-end that sent the dispatch. A process hosting many engines, exarch or a test binary, therefore never has one signal reach them all.
- **An idle Unix REPL** hears causes in its frontends, apart from the session's forwarder; a read that a cause ends comes to `ReadOutcome::Again`, and the session loop asks `session_ended`, which alone ends the session with the cause's status. The line editor's `Wake` hears root causes: rustyline's read is cut short only by a SIGINT, so it strikes the reading thread with one every 20 ms until the editor is dropped, while a read is registered, since a strike that falls before rustyline's handler, or between a redraw and the wait for a key, is lost. The minimal reader waits for its pipe from `forward_ambient` beside stdin, so every cause reaches it. A user interrupt changes the logical prompt's epoch: the minimal reader discards primary or continuation input at once, without ending the session ([[map/repl/frontend|frontend]]).

## Dispositions

`install(sig, Disposition)` is the only way a disposition changes; it first snapshots the inherited `SIG_IGN`s once, so children get them back (the nohup rule). Between fork and `execve` a child holds a handler on SIGTSTP that does nothing, since a child stopped there would leave ral waiting for the spawn; `execve` drops it. From the first loan of the terminal on, a handler, set through `catch`, counts SIGCONTs and does nothing else ([[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]). SIGWINCH is never named: crossterm owns it.

| `Disposition` | effect |
|---|---|
| `Interrupt` | raises an interrupt, whatever the signal; never touches the ladder |
| `Shutdown` | raises what the signal asks and ticks the ladder |
| `Abort` | raises what the signal asks; never touches the ladder |
| `Ignore`, `Default` | `SIG_IGN`, `SIG_DFL` |

`TERMINAL_CANCEL_SIGNALS` maps SIGINT to `Interrupted`, SIGQUIT to `Aborted`, and SIGHUP to `Terminated`. The shutdown handler defaults to session termination for SIGTERM; `terminal_cancel_cause` uses only the terminal mapping when interpreting reports from a foreground group.

- **ral REPL (Unix):** SIGINT `Interrupt`; SIGQUIT `Abort`; SIGTERM and SIGHUP `Shutdown`; SIGTSTP, SIGTTIN and SIGPIPE `Ignore`. The shell is never stopped itself, save that a prompt read from the background waits, stopped by SIGTTIN or by the SIGTTOU that the line editor leaves at its default, until the terminal is ral's again; ral waits in the group it was started in, the only one that the shell above brings to the front; and a stop reaching one of its children is the reaper's to answer ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]).
- **ral batch:** `Shutdown` on SIGINT, SIGQUIT, SIGTERM and SIGHUP.
- **exarch:** batch's table, then SIGINT replaced by `Interrupt`, so a stray SIGINT cancels the exchange and cannot kill exarch; SIGQUIT ends the fleet.
- **Windows:** batch's console handler counts events as the ladder does; the REPL's handler is non-escalating; exarch's handler claims Ctrl-C and Ctrl-Break first and reports them handled.

**No disposition restarts a call it cuts.** Every disposition is installed without `SA_RESTART`, pinned by `no_disposition_restarts_a_syscall`. A signal lands on whichever thread does not block it, so any blocked call in the process may return `EINTR`, a child's exit included, and every blocked call ral makes retries it.

- A poll slice retries against its slice's own deadline; a sliced read or write ends its slice unlanded; the reaper retries `waitpid`; a lent terminal's restoring `tcsetpgrp` and `tcsetattr` use `retry_on_intr`.
- rustyline relies on `EINTR` and its own handler to hear a SIGINT; the REPL unblocks it once, in `setup_signals`, for itself and its children.

## The escalation ladder

**Only a delivered shutdown signal walks the ladder.** `ESCALATION` counts `Shutdown` deliveries; the third calls `_exit` with the status of the cause the signal asks (130 for SIGINT, 131 for SIGQUIT, 143 for SIGTERM and SIGHUP), bypassing `atexit` hooks because the handler is async-signal context. It is a floor for a process whose cooperative delivery is wedged, so it is independent of the delivery it backstops: nothing else reads it for control. `clear()` resets it at acknowledgment boundaries, a fresh REPL prompt and each run's compile, and `escalation_pending()` exposes it for observation only.

- On a Windows console the first two events interrupt and the third calls `ExitProcess` with 130.
- Neither ladder signals a process: a child hears ral's teardown only from the scope that owns it.
- **An interactive Ctrl-C cannot force exit.** The REPL's SIGINT is `Interrupt` and exarch's Ctrl-C is a job stop, neither of which touches the ladder; repeated presses rewrite the same cause with `fetch_max`. The floor serves batch scripts, SIGQUIT delivered to exarch, and SIGTERM or SIGHUP delivered to any host ([[invariants/an-interactive-interrupt-never-escalates|an-interactive-interrupt-never-escalates]]).

## Gestures per host

### ral

| gesture | situation | effect |
|---|---|---|
| Ctrl-C | REPL, mid-evaluation, terminal not lent | SIGINT, `Interrupt`: `request_interrupt`, forwarded as `Strike(_, Interrupted)`; no ladder |
| Ctrl-C | REPL, in a line, a hook or the editor, with `run`s still queued from a key | the queued `run`s are dropped; queued edits and messages stay |
| Ctrl-C | REPL, idle, line editor | read as a byte; abandons the partial buffer; nothing is sent |
| Ctrl-C | REPL, idle minimal prompt | the tty drops the line and raises SIGINT; the reader hears it on its pipe, discards continuation input and prompts afresh; no later dispatch is struck |
| Ctrl-`\` | REPL, terminal not lent | SIGQUIT, `Abort`: `request_root_cancel(Aborted)`, forwarded as `End(Aborted)`; reaps the foreground and every worker, and the REPL loop exits |
| Ctrl-C, Ctrl-`\`, hangup | any ral host, terminal lent to a command or pipeline | the tty signals the foreground group; a reported signal raises `Interrupted`, `Aborted` or `Terminated` on the run's node: the job stops, no `try` sees it, the session lives |
| Ctrl-C | batch, `-c` | SIGINT, `Shutdown`: forwarded as `Strike(_, Interrupted)`, ladder +1 |
| SIGTERM, SIGHUP | any ral host | `Shutdown`: `request_root_cancel(Terminated)`, forwarded as `End(Terminated)`; externals are torn down SIGTERM-first, exit 143; ladder +1 |
| SIGQUIT | batch, `-c` | `Shutdown`: `request_root_cancel(Aborted)`, forwarded as `End(Aborted)`; ladder +1 |
| Ctrl-C, Ctrl-Break | ral on a Windows console | `request_interrupt`; batch counts the ladder; no console event is sent to any group, since the struck run's teardown breaks the groups it owns |

### exarch

| gesture | situation | effect |
|---|---|---|
| Ctrl-C, Esc | TUI, the window has seen an open job of the focused agent | asks the run to stop that job and take back its queued human text, which returns to the draft; helpers survive ([[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]]) |
| Ctrl-Shift-C, Cmd-C, Ctrl-Insert | TUI | copies the selection of the prompt box; with none, nothing |
| Ctrl-C | TUI, focused tab has no open job | nothing; `/quit` ends the exarchate, and `/detach` the window alone |
| Esc | TUI, focused tab has no open job | an edit key for the prompt |
| Ctrl-C, Ctrl-D, Esc | TUI overlay | closes the overlay; no job stop |
| SIGINT | a process that hosts an exarchate | `Interrupt`, forwarded by `signals::face` to every live root's current job |
| SIGTERM, SIGHUP | a process that hosts an exarchate | `Shutdown`, forwarded as the fleet's end with `Terminated`; ladder +1 |
| SIGTERM, SIGHUP, or the terminal closes | a window | the window ends, its draft kept in the history; the exarchate hears nothing |
| SIGINT, SIGTERM, SIGHUP | a starting window waiting for the greeting | its stream closes, cancelling startup |
| Ctrl-C, Ctrl-Break | exarch on a Windows console | exarch's handler requests an interrupt and reports it handled, so ral's ladder never sees it; `face` forwards it |

An agent's life, exchanges and the host's own endings (`/quit`, a writer failure, an idle timeout) are in [[internals/agent-lifecycle|agent-lifecycle]]. ral does not keep its own process group for a lone command so as to hear Ctrl-C itself: that would take the key from a program that reads it, such as an editor, a REPL or `less`.
