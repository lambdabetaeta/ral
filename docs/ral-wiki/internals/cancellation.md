---
verified_at_commit: 62cdb3b3b
verified_at_date: 2026-12-26
anchors: [Scope::poll, ScopeNode::cancel, SessionScope, CancelCause, POLL_SLICE, Shell::shield, Interrupter::interrupt, final_poll, signal_before_kill, WaitOutcome::cancelled_by, FirstFailure::bind_root, Run::cut_open, Run::exit_run]
---

# Cancellation

**Stopping work is one monotone, cause-bearing scope tree read cooperatively at steps and sliced waits; a stop names its owner, is caught by no `try`, and its status is a function of its cause.** A cancel is a request: it raises a flag on a node, and nothing stops until a reader samples that node's chain. Nothing is delivered, so nothing is lost. What a poll raises is a *stop*, an escape naming the scope node that owns it ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]]).

Signals and keys reach the tree only as causes raised on it by a host ([[internals/signals-and-gestures|signals-and-gestures]]). Which construct consumes a stop is in [[design/control-operators|control-operators]]; the status of each cause is in [[design/endings|endings]].

## The scope tree and its cause order

A scope node holds a flag, the instant the flag first rose, its parent and an optional shield. **A scope's cancellation is the join of the flags on its chain:** `j(s) = ⨆ flag(n)` over `s` and its ancestors ([[invariants/cancellation-is-monotone|cancellation-is-monotone]]).

- **`cancel(cause)`** sets the instant once, then `fetch_max`es the flag. A later, weaker cause never masks a stronger one in force, and the instant is written before the flag so a reader that sees the flag sees it.
- **One private `resolve`** folds the chain root-first; `in_force`, `cause`, `is_cancelled` and `poll` read it. It mutates nothing and takes no lock.
- **The name.** `in_force` returns the join and `ν`, the *outermost* node whose own flag attains it, a declared tie-break rather than a record of who struck first. A `ScopeId` (pointer identity) names a node; a stop carries it as its owner. A cause a collector writes on a stage whose ancestor already carries it renames nothing.
- **`Scope::poll`** returns the cause and its owner as domain data; `From<Cancellation> for Break` makes it `Break::stopped(cause, Some(owner))`, which no `try` catches.

The causes escalate in one order, `CancelCause`:

| cause | value | meaning | raised by |
|---|---|---|---|
| `ReaderGone` | 1 | a write at an abandoned pipeline edge | the pipeline collector or the stage's managed pipe sink |
| `Interrupted` | 2 | the foreground was asked to stop | Ctrl-C, Esc, a batch SIGINT |
| `Cancelled` | 3 | a targeted teardown | `cancel`, a `race` loser, a gather's halt, a host's life ending |
| `TimedOut` | 4 | a wall-clock ceiling expired | `process::deadline` |
| `Terminated` | 5 | the session was asked to end | SIGTERM, SIGHUP; also a collector tearing down unobserved stages |
| `Aborted` | 6 | the session root is being reaped | Ctrl-`\` |

### Where nodes are minted and who writes them

Every node descends from a session's `SessionScope`, which hands out no node of its own. Each minting point is a frame or a base.

- The session anchor is the root's one child, minted at construction; a run's frame nests under it, so cancelling a run never reaches a session worker while cancelling the root reaches both.
- A host's dispatch scope hangs under the anchor, and a run's node under the frame it displaces, so a nested run observes what encloses it: its outer run's interrupt and its outer run's wall.
- A worker's node hangs under its `WorkerParent` scope: the session root for a run outside any gather, else the gather's entry scope (a batch script is one). A loose worker is therefore off every run's chain, and a foreground cancel never reaches it.
- A pipeline mints one node per thread stage under the *current* scope, so a pipeline inside a cleanup is masked with it.
- A guard's acquisition and release each mint a shield, a view nothing writes.

**A stop has one owner, not necessarily one source of strikes.**

- Shutdown strikes the root, the host interrupts the dispatch node, and the wall and terminal reports strike the run's node.
- `cancel`, a `race` loss, the owning frame's halt and session teardown can strike a worker.
- A collector strikes its stage nodes and delegates only the local `ReaderGone` strike to a stage's pipe sink. This delegates neither consumption of the stop nor authority to signal a child.

A gather is a scope over its births. On return it closes enrolment and joins each unclaimed child; on halt it cancels and drains them; either way it waits, within one shared grace and without polling, for every accepted child to reach a terminal state ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]], [[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]], [[internals/workers|workers]]).

### Three types name the capabilities

- **`Scope`** reads (`poll`, `cause`, `child`, `shielded`) and has no write.
- **`ScopeNode`** writes (`cancel`) and derefs to its view.
- **`SessionScope`** is minted once per `Shell`, and exarch holds one per fleet. The run writer's first failure is bound to the fleet root, not to one agent. Transport disconnection unblocks socket calls and stops the peer engine's own runs on EOF, but does not strike the host agent's scope ([[decisions/261218_a-location-makes-and-reaps|a location makes and reaps]]).

The owner's node is run-invariant and lives on `Mooring::home`, a `ScopeNode`; writes aim at it: the key a terminal tenant heard, a stage's group membership, a `cancel`. The current scope is a descendant swapped by frames and lives on `Shell::scope`, a `Scope`; reads consult it: `poll`, every sliced wait, a child's attribution, the collector's loop. At a base they coincide; inside acquisition or release the scope is a shield under the node. A managed pipe sink strikes the stage node it carries, not whatever current scope it polls ([[internals/pipeline-execution|pipeline-execution]]).

## Agent life ends

**A scope strike stops work; only an accepted decision can close a durable life.** Human-root homes descend from the fleet root, and helper homes nest under their parent's.

- An *orderly end* decides the close of precisely the affected subtree, sealing it against new work while appending. It unlocks, certifies, then cancels the affected homes before joining. An observer of the close joins certification of that line before teardown. Clear and rebind use the same order to end superseded descendants.
- A *cut* bars a human-root tree from the log in memory and cancels its home, in one critical section, without writing or syncing a close. The run as a whole is cut by cancelling its root scope: that cancellation is what "ended" means, so nothing can be ended and still running, or the reverse. A terminal human-root failure cuts its tree; a writer fault cuts the run. Host shutdown cuts the run. The cut leaves the record as a possible crash prefix, so a still-open life can be [[internals/resume|resumed]].
- New work is excluded before a polling owner feels the cancellation. Ports and signal forwarding do not own joins. The remaining retirement is local to the owners and cannot supply a durable report ([[internals/agent-lifecycle|agent lifecycle]]). SIGINT targets running work rather than closing or cutting the fleet.

## Where cancellation is observed

**Step boundaries.** `Shell::poll` reads the current scope and raises the stop in force at:

- the machine's loop, once before each computation, and before a builtin's body, so any loop of ral calls is preemptible and a call opens no redirect under a stop ([[internals/evaluator-machine|the machine]]);
- the native loops in `fold-lines` and `range` ([[invariants/an-iterating-builtin-polls-per-element|iteration polls]]);
- pipeline launch, before each stage's spawn;
- a base's **closing poll** (`final_poll`), the first half of its return clause: a run, a worker and a stage read their node once more after the body settled, so a stop that landed after the last poll is not lost. The join supersedes the body's ending unless that ending outranks it in the one order of endings (`Break::rank`, the pipeline fold's) or is the join itself, located; an `exit` has already left. A run's wall is disarmed first, and a firing already claimed is waited for, so nothing fires after this poll. A run's node is read as well once its source is compiled: a stop then in force outranks a check's answer and a refusal, and the program does not start.

Returning a value is not a poll boundary: delivering a returned value to a frame polls nothing, and a successful acquiring guard restores its scope and installs release before its body's first poll ([[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]).

**One base frame.** `Shell::base` is every base: the body under `catch_unwind`, the closing poll on `home`, and an unlocated failure or stop claimed for the last call site, so a stop that passes a worker keeps its caret as an error does. A thread that never reported is a panic with one wording, which a collector re-raises as it does a panicked stage.

**Sliced waits.** A scoped wait reads the scope before each wait of at most `POLL_SLICE`, so an always-ready stream still polls once per chunk.

- These waits include scoped pipe I/O, ral's own writes to its standard streams and to a redirect's target, the collector's receive, ordinary drain joins, the enquiry park, and the `await`, `race` and `first-settled` sweep. A drain's source read and finite delivery protocol are separate ([[internals/output-capture-and-detachment|output capture and detachment]]). The worker sweep polls the caller's scope before inspecting any handle, so a pending cancellation is never lost to an already-ready worker.
- **A stop is not an end of file.** A scoped read (`SourceReader::interruptible`, the only way to read a source) fails with the `Cancellation` inside its `io::Error`, and `read_failure` turns that into the stop, so no consumer can take a stopped read for a finished one. An end of file is polled too, since the cause may have killed the writer. A stop that lands later is met at the machine's next poll, before a `try` handler takes its first step.
- **A cancellation is sampled; an ending rings.** A wait for something ral itself ends sleeps on that ending, and still re-reads its witness and its scope every slice, so nothing hangs on the edge alone. An ordinary drain join waits on a channel that disconnects when the drain's thread has returned or unwound, its sink already released (`DrainThread::ended`). A worker's publication moves one process-wide count (`note_ending`), and a sweep reads the count before it looks at the handles, so an ending that lands during the sweep cuts the sleep short (`sleep_past`). The count is only a hint: a live-thread ticket does not ring, and its waiters rely on the slice.
- **A write lands before it asks.** Where a stream has room, a chunk is written even under a stop, so that the last words of a cancelled program arrive; only a chunk that finds no room, and the rest of a longer write, ask the scope (`write_shared`). A regular file never waits and is written whole.
- **An open is cut, not sliced.** The open of a redirect's FIFO waits for the other end, and no poll can tell of its arrival without a byte. So it is made on a thread of its own, and on a stop the waiter sends that thread SIGURG, whose handler does nothing, once a slice until the call has answered `EINTR` (`open_stoppable`, `cut_system_call`).
- The slice is a sampling period, not a bound: the latency to a stop is the slice plus the step in progress plus the scheduler.
- **Teardown waits read no scope**, since the waiter's own may be what was cancelled. `wait_ended(deadline, ended)` re-reads a witness at each ending and each slice: a worker group and `race`'s losers wait on published handles; the registry's `cancel_all` waits on live-thread tickets, which outlive the handle's publish.
- On Windows a pipe cannot be waited on with a timeout, so the collector interrupts a blocked thread stage and ordinary drain joins can interrupt blocked pumps (`CancelSynchronousIo`). An aborted read took nothing and a retry rechecks control; an aborted write may have delivered an unknown prefix, so it is never retried: under the scope's cause it is that stop, with no cause an error naming the unknown delivery. A blocked scoped read, `ask`'s terminal read included, needs an interrupt to see a stop.
- **A thread and its interrupts take turns.** `CancelSynchronousIo` does not return while its thread has a synchronous request in flight, and one issued after the call began, on any handle, holds it as well as the one it found, whether that was aborted or completed by itself. A thread that blocks again at once would so trap its canceller inside the call, and no further interrupt, cause or deadline would be seen. So an `Interrupter` holds a lock over its call, and the thread that adopted it passes that lock before and after each call that may block (`blocking`): scoped reads, drain reads, sink writes and the callback of a watched line.
- **An interrupt judges the call it aborts.** `blocking` takes the scope whose cause stops the call, and keeps it under that lock while the call is in flight. A stage is interrupted only where a cause is in force on *that* scope: a cleanup's write runs under the shield, so an ancestor's cause leaves it alone until the grace ends, and `Aborted` reaches it at once. `Shell::scope` may be replaced anywhere without telling anyone, since the gate reads what the call itself polls. A request made outside `blocking`, such as a file operation, is never aborted, as on Unix.

A computation that reaches neither a step nor a slice, a tight Rust loop inside one builtin or a host wait outside the sliced rule (an inherited terminal stdin, a file read, a watched line that the host prints, a write that finds room for only a part of itself in a terminal nobody reads), is not interruptible by this path: the contract is cooperative.

## Who consumes a stop

- A pipeline collector consumes every stop naming one of its stages' nodes, whatever its cause ([[internals/pipeline-collector|pipeline-collector]]).
- A worker's base consumes every `Cancelled` or `TimedOut` stop whose owner is a node of the session other than its root (its own, an ancestor worker's, the call it is a child of) into the handle's `cancelled` or `timed-out` error, keeping the stop's location, so a cancel made inside the session is the awaiter's failure and not a foreign stop that ends its run (`convert_own_stop`; [[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]).
- Root causes (`Terminated`, `Aborted`), `Interrupted` and an unnamed stop pass every base and reach the top as the `Stopped` ending; only the cause is sent ([[design/endings|endings]]).
- No `try`, `?`, `exits`, `attempt`, `retry`, `tolerate` or `passes` sees a stop ([[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]]).

## The shield

**A `guard` shields acquisition and release within one budget from the strike.** Both use `Shell::shield(grace)`: the current scope becomes `scope.shielded(grace)` for that phase, restored on return, halt and abandon.

- A shielded node admits from its ancestors only `Aborted` and, once `since + grace` has passed, everything. `since` is the earliest strike on the chain above it, and the grace is capped by the nearest enclosing shield's. The shield exists only as a `Scope`, so its own flag is never written and a descendant's own cause stays visible. Every cleanup of one unwinding therefore ends by one instant ([[invariants/a-strike-buys-one-grace|a-strike-buys-one-grace]]).
- **The shield covers owned work, not every birth inside it.** Pipeline stages hang under the current scope, and external children and nested machines read it. A worker hangs under its owner's scope, so a worker spawned during acquisition is not moved under the shield; a `gather` opened inside either phase owns masked children. Delegate acquisition through that owner: `guard { gather { let h = spawn { … }; await $h } } { |r| … } { |r _| … }`.
- Entry polls before acquisition, so a pending stop holds nothing. `Acquire` restores the scope and installs `Guard` without a poll, so the body's first poll can stop it only after release is secured ([[invariants/a-guard-installs-release-before-the-body-polls|a-guard-installs-release-before-the-body-polls]]). A halting acquisition runs no release; one that outlasts the grace can leak what it held, and one finishing just inside it leaves the release only the remaining budget ([[decisions/261111_a-guard-acquires|a-guard-acquires]]).
- The shield is cooperative. A signal the tty or a collector sends to the group still reaches acquisition's or release's children, and a child that dies of it is a process failure, since the current scope carries no cause to attribute it to; in acquisition that can halt before any release is installed.

## External children: teardown by cause

**A teardown ends the children that ral started, wherever they went, and the groups they were placed in; it neither hunts nor waits for a process that one of them sent elsewhere.** A child that left its group hears the same signal and the same kill as one that stayed, with the group it leads. The grace ends with ral's own children, so what one of them left in the background is killed with its group and may be cut short in tidying up. What was sent elsewhere may keep a pipe of ral's: ral closes its own end and goes on ([[internals/output-capture-and-detachment|output-capture-and-detachment]]). In a guest the command's domain holds these too, and is killed.

The process-wide reaper posts a child's exit onto its collector's channel, a lone command's included; the collector receives a slice at a time, reading the current scope between slices. A cause in force starts the teardown, and the grace wait inside it is sliced too, ending at once under `Aborted`. `signal_before_kill(cause)` determines whether teardown first delivers a signal and waits:

- **`Interrupted`** opens with SIGINT, waits `TEARDOWN_GRACE` (500 ms), then kills the group (or, ungrouped, the pid): a child that traps SIGINT still dies, with its grandchildren.
- **`Cancelled`, `TimedOut`, `Terminated`** open with SIGTERM, with the same grace and kill; a `Terminated` hands the tree the very signal the supervisor sent ral.
- **`ReaderGone`, `Aborted`** have no grace signal: a reader-gone cut must not hand the verdict back to the producer's own disposition, and an abort has none to offer. When a sink strikes a stage, the collector polling that stage's scope still owns any child signal and records what it sent.
- **On Windows** every graceful cause opens with Ctrl-Break, which only an owned console group takes; a pid is killed at once in the grace's place.

A collector signals the group it owns and addresses every other child by pid ([[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]); a teardown cancels before it joins ([[invariants/a-teardown-cancels-before-it-joins|a-teardown-cancels-before-it-joins]]). Every external wait, a lone command's included, is this one receive-and-teardown shape; ral does not suspend, so a stop never reaches the channel ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]], [[internals/pipeline-execution|pipeline-execution]]). A SIGTERM delivered to ral preempts even a foreground wait through the root cause, read at the next slice. Each process is sent each signal at most once, through the teardown of the scope that owns it ([[decisions/260905_one-delivery-path|one-delivery-path]]).

### Attribution

A child's death passes through `command::ending`, which asks `WaitOutcome::cancelled_by(cause)` whether it was a cancellation; if so `Break::cancelled` makes it a stop carrying the join of the current scope, exactly as a poll point does, and otherwise it is the child's own failure. `cause` is the strongest in force on the current scope when the death is observed, not only what ral sent: under a shield a key the tenant heard is no cause, and the death is a failure. A death is a cancellation only by a signal of a cause in force; with no cause in force every death is the child's own ([[invariants/a-death-is-a-cancellation-only-by-its-causes-signal|a-death-is-a-cancellation-only-by-its-causes-signal]]).

**A terminal signal can cancel the run through a foreground loan** ([[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]]). The terminal signals the foreground group. Its report lets the loan's `KeyWatcher` raise the cause on `Mooring::home`:

- a lone command is heard when the terminal is reclaimed, the instant the command is dead and before its pumps are joined ([[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]]); its collector then reads the current scope once, so Ctrl-C ends the command stopped with `Interrupted`, unless a shield masks it, when the death is the command's own `signaled 2` failure and the stop follows at the cleanup's first poll after the grace. What the command left in its group is then killed, as for a pipeline; a server that must stay is started in a session of its own, or with `detach` where the host has it;
- a pipeline's loan is held by its collector: the reader of its anchor's reports raises the cause of each terminal signal, during the wait for a program to start too, and the teardown follows from the scope read at the next slice, which lets a shield hold it off;
- an external inside a stage body is the one case the loan cannot settle: its collector reads the scope as the reaper posts its death, racing the strike. If it loses, the stage reads `signaled 2`, a failure ranking under the stop the run's own poll then raises, so the run stops either way.

A command in ral's own group, as an event hook runs one, has a `KeyWatcher` but no loan (`Placement::Share`). A key signals it and ral together, so its death by SIGINT raises `Interrupted` if `interrupt_epoch` has moved since its birth, and nothing otherwise: the forwarder's strike may lag the death, but ral's handler has run by then.

Elsewhere without a foreground loan (exarch, a stage thread, a worker's pipeline), a reported signal raises no new cause. A child's self-inflicted SIGINT is then a failure unless there is already a matching cause in force. On Windows ral already hears Ctrl-C itself, so no loan attributes a key and a Windows teardown ends every process it kills with one fixed exit code.

## See also

- [[internals/signals-and-gestures|signals-and-gestures]]: signals, keys, the escalation ladder, and host forwarding.
- [[internals/agent-lifecycle|agent-lifecycle]]: an agent's life, exchange and Stop.
- [[internals/output-capture-and-detachment|output-capture-and-detachment]], [[internals/pipeline-execution|pipeline-execution]]: the foreground-deadline and group-teardown paths that read the scope.
- [[decisions/260706_signals-are-causes|signals-are-causes]]: causes on one order, forwarded by hosts.
- [[map/core/process|process]]: the files for scopes, signals and the reaper.
