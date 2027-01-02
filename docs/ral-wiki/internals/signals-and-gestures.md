---
verified_at_commit: e32be66d3
verified_at_date: 2027-01-02
anchors: [hear_signals, IfIgnored, Ambient, ENDING, ESCALATION, until_a_signal, Scope::until_interrupted, interruptibly, SessionScope::of_process, forward_ambient, install, reset_child_signals, terminal_cancel_cause, KeyWatcher::hear]
---

# Signals and gestures

**A signal is not delivered, it is read: a handler moves one of two words, and a scope reads them at each poll.** What a cause does once in force is [[internals/cancellation|cancellation]]; this page is how a signal or key becomes one, and what each host does with it ([[invariants/a-signal-only-raises-a-cause|a-signal-only-raises-a-cause]]).

## Two words, read by scopes

- **The ending** is the strongest cause that ends this process. It only rises. `SessionScope::of_process` reads it, and so does every scope under that root, whenever it was made.
- **The interrupts** are a count. `Scope::until_interrupted` makes a child that is interrupted once the count passes what it was at its making, and `until_a_signal` one of a root of the process, so a Ctrl-C at an idle prompt never stops the next line.
- **Nothing has an address and nothing lags.** A host says from when a scope counts by making it, and runs what a person starts `within` it: a script is its boot and its text, a line is its `pre-exec` hooks and itself. **A run at work needs no wake-up.** Each sliced wait reads its scope. What is at rest sleeps and is told to look again by `forward_ambient`, which may tell it late or twice; the truth is the scope. It serves exarch's `face`, the place keeper and the prompts' `Wake`.

## Taking the signals over

`hear_signals(ending, ignored)` installs one handler for this system's signals and returns a scope older than the first handler. Every delivery raises what its signal asks. A signal that asks a cause in `ending` also writes the ending and is counted. `IfIgnored::Leave` leaves alone a signal that the process was started ignoring (the `nohup` rule); `Hear` takes it all the same.

| Signal (Unix) | Console event (Windows) | asks |
|---|---|---|
| SIGINT | Ctrl-C, Ctrl-Break | an interrupt |
| SIGQUIT | | the ending, `Aborted` |
| SIGHUP, SIGTERM | close, logoff, shutdown | the ending, `Terminated` |

| Host | `ending` | ignored signals |
|---|---|---|
| ral, a script | interrupt, `Aborted`, `Terminated` | `Leave` |
| ral, the REPL | `Terminated` | `Hear` |
| exarch | `Aborted`, `Terminated` | `Leave` |
| exarch's place keeper | none | `Hear` |

- **ral (batch):** one scope covers boot and the script. A report that ended stopped cancels it too, for a key that only a program heard.
- **ral (REPL):** each line has its own scope, made when the line is entered. So has every hook but `pre-exec`, which runs in its line's. The boot dispatch has none that counts interrupts: the loader gives each startup file, and the `--capabilities` profiles together, one of their own (`interruptibly`, `core/src/shell/load.rs`), so that a Ctrl-C ends a file that hangs and the login still gets a prompt. From the POSIX profiles until `hear_signals`, SIGINT and SIGQUIT are ignored. A line that ended interrupted cancels its scope.
- **exarch:** the fleet's root is a root of the process. `signals::face` also forwards an interrupt to every live root's current job and the ending to the fleet's end, which wakes the owners of quiesced agents (those whose work has finished or was stopped).
- **A socket engine** takes no signal over, so a SIGTERM ends it at once. Its front end reads the end of the connection, and its keeper or guest sweeps what it started.
- **An idle REPL** wakes its blocked read with a signal to its own thread, every 20 ms until the reader is dropped, since a strike can fall before the read. The line editor's `Wake` heeds the ending and strikes with SIGINT, the only signal that cuts rustyline's read. The minimal reader's heeds every cause and strikes with SIGURG while it waits in `select`; it then asks its line's scope, so a Ctrl-C discards the input at once ([[map/repl/frontend|frontend]]).

## Dispositions

`install(sig, Disposition)` and `catch` are how the parent changes a disposition. The first change of a signal notes whether it was ignored, and `reset_child_signals` gives a forked child `SIG_IGN` or `SIG_DFL` for each changed signal accordingly, and `SIG_DFL` for SIGPIPE. Between fork and `execve` a child holds a handler on SIGTSTP that does nothing, unless it is ignored, since a child stopped there would leave ral waiting for the spawn. From the first loan of the terminal on, a handler counts SIGCONTs and does nothing else ([[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]). SIGWINCH is never named: crossterm owns it.

A `Disposition` is `Ignore`, `Default` or `Absorb` (a handler that does nothing, so a blocked call answers `EINTR`).

- **ral REPL (Unix):** SIGTSTP and SIGTTIN are ignored and SIGURG absorbed. The shell is never stopped itself, save that a prompt read from the background waits, stopped by SIGTTIN or by the SIGTTOU that the line editor leaves at its default, until the terminal is ral's again; ral waits in the group it was started in, the only one that the shell above brings to the front; and a stop reaching one of its children is the reaper's to answer ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]).
- **An ignored key stays ignored.** A pipeline's anchor catches the terminal's signals whatever it inherited, so `KeyWatcher::hear` drops one that ral itself ignores.
- **A death is no key by SIGTERM.** `terminal_cancel_cause` reads SIGINT, SIGQUIT and SIGHUP alone.

**No disposition restarts a call it cuts.** Every disposition is installed without `SA_RESTART`, pinned by `no_disposition_restarts_a_syscall`. A signal lands on whichever thread does not block it, so any blocked call in the process may return `EINTR`, a child's exit included, and every blocked call ral makes retries it.

- A poll slice retries against its slice's own deadline; a sliced read or write ends its slice unlanded; the reaper retries `waitpid`; a lent terminal's restoring `tcsetpgrp` and `tcsetattr` use `retry_on_intr`.
- rustyline relies on `EINTR` and its own handler to hear a SIGINT; the REPL unblocks it once, in `setup_signals`, for itself and its children.

## The third signal

**The third counted signal exits at once.** The handler calls `_exit`, or `ExitProcess` on Windows, with the status of the cause it asks (130, 131 or 143): a floor for a process that no longer reads its scopes. A counted signal ends the process, so nothing resets the count or reads it for control. Which signals are counted is the host's `ending`, so **an interactive Ctrl-C cannot force exit** ([[invariants/an-interactive-interrupt-never-escalates|an-interactive-interrupt-never-escalates]]). The exit signals no process, and no console event is sent to any group: a child hears ral's teardown only from the scope that owns it.

## Gestures per host

### ral

| gesture | situation | effect |
|---|---|---|
| Ctrl-C | REPL, in the rc or `plugins.ral` | the file ends as a failed one does; in a `--capabilities` profile, the session ends |
| Ctrl-C | REPL, mid-evaluation, terminal not lent | the line's scope is interrupted: no further `pre-exec` hook, line or `post-exec` runs under it |
| Ctrl-C | REPL, in a line, a hook or the editor, with `run`s still queued from a key | the queued `run`s are dropped; queued edits and messages stay |
| Ctrl-C | REPL, idle, line editor | read as a byte; abandons the partial buffer; nothing is sent |
| Ctrl-C | REPL, idle minimal prompt | the tty drops the line and raises SIGINT; the reader discards continuation input and prompts afresh |
| Ctrl-`\` | REPL, terminal not lent | the ending, `Aborted`: reaps the foreground and every worker, and the REPL loop exits |
| Ctrl-C, Ctrl-`\`, hangup | any ral host, terminal lent to a command or pipeline | the tty signals the foreground group; a reported signal raises `Interrupted`, `Aborted` or `Terminated` on the run's node: the job stops, no `try` sees it, the REPL lives |
| Ctrl-C | batch, `-c` | ends the script, status 130; counted |
| SIGTERM, SIGHUP; SIGQUIT in a script | any ral host | the ending, `Terminated` or `Aborted`: externals are torn down, exit 143 or 131; counted |

### exarch

| gesture | situation | effect |
|---|---|---|
| Ctrl-C, Esc, `/stop` | TUI, the window has seen an open job of the focused agent | asks the exarchate to stop that job and take back its queued human text, which returns to the draft; helpers survive ([[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]]) |
| Ctrl-Shift-C, Cmd-C, Ctrl-Insert | TUI | copies the selection of the prompt box; with none, nothing |
| Ctrl-C | TUI, focused tab has no open job | nothing; `/quit` ends the exarchate, and `/detach` the window alone |
| Esc | TUI, focused tab has no open job | an edit key for the prompt |
| Ctrl-C, Ctrl-D, Esc | TUI overlay | closes the overlay; no job stop |
| SIGINT | a process that hosts an exarchate | an interrupt, forwarded by `signals::face` to every live root's current job |
| SIGTERM, SIGHUP, SIGQUIT | a process that hosts an exarchate | the ending, forwarded as the fleet's end; counted |
| SIGTERM, SIGHUP, or the terminal closes | a window | the window ends, its draft kept in the history; the exarchate hears nothing |
| SIGINT, SIGTERM, SIGHUP | a starting window waiting for the greeting | its scope is stopped and its stream closes, cancelling startup |
| Ctrl-C, Ctrl-Break | exarch on a Windows console | an interrupt, which `face` forwards |

An agent's life, exchanges and the host's own endings (`/quit`, a writer failure, an idle timeout) are in [[internals/agent-lifecycle|agent-lifecycle]]. ral does not keep its own process group for a lone command so as to hear Ctrl-C itself: that would take the key from a program that reads it, such as an editor, a REPL or `less`.
