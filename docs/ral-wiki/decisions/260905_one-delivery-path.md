---
status: active
amended_by: [decisions/260924_the-lent-terminal-returns-the-gesture]
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [CollectState::cancel_all, signal_before_kill, signals_of, WaitOutcome::cancelled_by, Group::must_signal, Disposition]
---

# One delivery path

**A cancellation reaches each process once, through the teardown of the scope that owns it, and a stronger one is heard only where its signal differs.**

## Context

A process cannot tell a signal from the cancel tree's teardown from one a signal relay sent, so two delivery paths gave one interrupt to a process twice.

## Decision

- **There is no relay.** The interactive SIGINT disposition is `Disposition::Interrupt`, which calls `request_interrupt`; the host forwards it as `Control` to the dispatch in flight ([[decisions/260706_signals-are-causes|signals are causes]]).
- **One send of each signal per process.** `CollectState::cancel_all(cause)` is ral's whole delivery for a pipeline: it writes the cause on every live stage, sends one grace signal to the addresses it owes, waits `TEARDOWN_GRACE`, kills, drains. A group ral owns is signalled whole; a group it joined is signalled by pid through the member's own watch.
- **A cause that rises during the grace sends its signal only if it differs from the one sent.** `Interrupted` then `Terminated` is SIGINT then SIGTERM, for a process may ignore the first; `Cancelled` then `Terminated` is one SIGTERM, for many programs read a second as an order to skip their cleanup. The grace is not extended.
- **A key the terminal already delivered is not re-sent.** The tty gives a foreground group its own copy of Ctrl-C, so a group in ral's own process group is owed nothing for `Interrupted`, and a key the loan heard at least as strong as the cause suppresses the grace signal; the thread stages are still cancelled and the grace still waited. One case is not covered: where the last stage's end is filed before the key is heard, the loan is over by the teardown, and what the stages left in the group hears a Ctrl-C again, with `SIGKILL` right behind it. Only a terminal ral lent can report a key ([[decisions/260924_the-lent-terminal-returns-the-gesture|the lent terminal returns the gesture]]).
- **`signal_before_kill(cause)` is the one cause-to-signal table**, read by `cancel_all` and, through `signals_of`, by the attribution of a death: `Interrupted` is SIGINT; `Cancelled`, `TimedOut` and `Terminated` are SIGTERM; `ReaderGone` and `Aborted` send nothing and go straight to the kill, at every nesting level. The grace table is in [[internals/cancellation|cancellation]].
- **Attribution is `WaitOutcome::cancelled_by(cause)`.** A death is the cancellation it was iff it is by a signal of a cause in force; the attributed death is `Break::cancelled(cause, scope)`, the same stop as any poll point's, so a cause's status does not depend on whether it landed before or after the spawn. A pipeline external torn down under a deadline reports the deadline in the same words a standalone external does.

## Rejected

- **Keep the relay and de-duplicate by flag.** Two paths that must agree about who already sent what; the flag would be a second copy of a fact the delivery already carries, kept in the wrong place.
- **Keep the relay for spawned workers' pipelines.** It contradicts the rule that Ctrl-C spares a loose worker ([[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]]): the cancel tree spares it deliberately, and a relay around the tree would kill it anyway.

## Consequences

- One Ctrl-C is one SIGINT per external, including an external inside a thread stage, whose waiter joins the group as a member and opens only with a cause its stage's scope does not already hold.
- `!{ yes | cat } | head -1` exits 0: a nested pipeline's reader-gone teardown sends no catchable SIGTERM, so `yes` is not reported as `killed by signal 15`.
- A `spawn`ed worker's pipeline survives a Ctrl-C at the prompt: nothing relays around the cancel tree. On Windows the console handler raises the interrupt and nothing else, and a group hears Ctrl-Break only from the teardown of the scope that owns it.
- A signal landing between the anchor's exec and its handler install kills the anchor, whose own watch reports it and tears the pipeline down anyway.

## Where

- `core/src/shell/exec/pipeline/collect.rs`: `CollectState::cancel_all`; `core/src/process/group.rs`: `Group::must_signal`.
- `core/src/process/signal/unix.rs` and `windows.rs`: `signal_before_kill`; `core/src/process/signal.rs`: `signals_of`.
- `core/src/process/outcome.rs`: `WaitOutcome::cancelled_by`; `core/src/shell/runtime/flow.rs`: `Break::cancelled`.

See [[internals/pipeline-collector|pipeline collector]], [[decisions/260904_one-reaper-one-fold|one reaper, one fold]] and [[decisions/260905_the-cut-is-at-the-write|the cut is at the write]].
