---
status: active
amended_by: [decisions/261029_an-agent-is-a-thread]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [CancelCause, ScopeNode::cancel, RootCause, request_interrupt, request_root_cancel, forward_ambient, ControlSender::hear, ESCALATION, Disposition, KeyAction]
---

# Signals are causes

**A signal or key only raises a cause; a scope's cancellation is the join of the causes over its ancestors on one total order; hosts forward ambient causes to the scopes they face; a key stops only the focused job.**

## Context

A signal handler holds no scope and may do only async-signal-safe work, yet a blocked external, a parked enquiry and a worker thread must all stop for it. Three questions follow. What does a handler write? Which scopes hear it? What forces an exit when cooperative delivery is itself wedged?

## Decision

- **Causes are one total order.** `CancelCause` is `ReaderGone < Interrupted < Cancelled < TimedOut < Terminated < Aborted`. A node records its cause with `fetch_max`, so cancellation is one-way and a weaker cause never lowers a stronger one ([[invariants/cancellation-is-monotone|cancellation is monotone]]).
- **A scope's cancellation is the join over its chain.** A node's own flag joins every ancestor's; the chain is walked, never flattened, so a subscope keeps its own flag and still sees its parents. The cause names the outermost node that attains the join, and that node is the stop's owner ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters are handlers for poll]]). A shield masks the chain above it for a bounded grace ([[invariants/a-strike-buys-one-grace|a strike buys one grace]]).
- **A handler raises one of two ambient causes and nothing else** ([[invariants/a-signal-only-raises-a-cause|a signal only raises a cause]]). An interrupt bumps a counter; a shutdown request is a `RootCause` joined into one process cell. No scope folds either cell.
- **A host forwards them.** `forward_ambient` hands each ambient cause to a host callback on a thread of its own, and the host delivers it to the scopes it faces. A ral front-end sends `Control::Strike(dispatch, Interrupted)` for the dispatch in flight and `Control::End(cause)` for the session root; the socket engine process hears only shutdown; exarch stops the current exchange of each human-facing root for an interrupt and ends the fleet for a shutdown.
- **The two causes differ in time.** A shutdown request is absolute: once raised it reaches every listener, including one registered later. An interrupt is aimed at what ran when the key was struck: a listener registered after it never hears it, and a front-end strikes only a dispatch sent before the interrupt was raised, so a Ctrl-C at an idle prompt does not unwind the next line.
- **A loose worker is spared an interrupt by the shape of the tree.** A run's frame and a loose worker are siblings under the session root, so an interrupt on the frame misses the worker and a shutdown on the root reaches both ([[invariants/a-cancel-reaches-what-its-target-started|a cancel reaches what its target started]]).
- **Escalation is a separate counter.** `Disposition::Shutdown` increments `ESCALATION` on every delivery; the third `_exit`s with the status of the cause the signal asks (130, 143). Nothing delivers through it, so it still works when cooperative delivery is wedged. Interrupt and abort never touch it ([[invariants/an-interactive-interrupt-never-escalates|an interactive interrupt never escalates]]). Handlers are installed without `SA_RESTART`, so every blocked call retries `EINTR` itself and a signal can end a wait.
- **A key stops one job.** Esc and Ctrl-C are `KeyAction::Cancel` and `Stop`; both call `port().stop(focused, job)`. The focused agent stays alive and steerable, helpers keep working, and no key ends an agent ([[invariants/a-key-stops-a-job-never-an-agent|a key stops a job, never an agent]]).

## Rejected

- **A self-pipe or fd every wait selects on.** It buys sub-slice latency at the price of a per-platform wait design; sliced waits that re-read the scope every 10 ms already serve every timeout kill.
- **Published `AtomicPtr` slots aliasing a run's flag.** A handler loaded the pointer at one instant and dereferenced it at another, and a process-directed signal lands on any thread, so the run frame could die between the two. Publication also needed a one-publisher rule and LIFO restore that nothing enforced.
- **Scope-folded ambient cells** (a scope reads a cell iff minted facing it). Routing by constructor needed spend-on-entry bookkeeping and a facing/hearing distinction for the REPL's hook shell. Forwarding makes each host name the scopes it faces.
- **A key that ends the agent**, or one that cascades to a subtree. Interrupting a turn and ending an agent are different acts; only explicit lifecycle commands end one.

## Consequences

- Nested runs share an interrupt: a Ctrl-C during a nested run unwinds the nest when the outer run resumes, as in a POSIX shell.
- A signal landing while no host listens reaches only the ladder. A shutdown request stands for a later listener; an interrupt is lost.

## Where

- `core/src/process/cancel.rs`: `CancelCause`, `ScopeNode::cancel`, `RootCause`, `request_interrupt`, `request_root_cancel`, `forward_ambient`; the module header states that no scope folds the ambient causes.
- `core/src/carrier.rs`: `ControlSender::hear`, `forward_signals`.
- `core/src/process/signal.rs`, `signal/unix.rs`, `signal/windows.rs`: `ESCALATION`, `Disposition`, the handlers.
- `exarch/src/signals.rs` (`face`) and `exarch/src/tui/app.rs` (`KeyAction`).
- Pinned by `a_worker_is_spared_the_interrupt_and_hears_the_shutdown` (cancel.rs), `interrupt_and_abort_never_escalate` (signal/unix.rs), `a_delivered_signal_reaches_the_faced_trunk_without_escalating` (exarch/src/signals.rs).

See [[internals/cancellation|cancellation]] and [[internals/signals-and-gestures|signals and gestures]].
