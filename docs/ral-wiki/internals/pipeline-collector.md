---
verified_at_commit: f0f06629
verified_at_date: 2026-12-17
anchors: [Event, Effect, step, CollectState, CollectState::fold, CollectState::vacate, CollectState::settle_lone, CollectState::cancel_all, CollectState::kill_live, StageObservation, Settlement::observe, drained]
---

# The pipeline collector

**One collector settles a pipeline by a pure fold over lifecycle events, forgives only what it caused, and tears down by killing everything before joining anything.**

Every external, in a pipeline or alone, is waited by one collector. A standalone command is a pipeline of one: it differs only in where its child landed (a group of its own, its enclosing stage's, or ral's), which decides what the collector may address ([[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]). How the pipeline is built and wired is [[internals/pipeline-execution|pipeline-execution]].

## One channel of events

Every lifecycle edge arrives as one `Event` on one channel. `Event` has six variants:

- `Ended(ix, outcome)`: an external's raw exit, posted by the reaper's watch ([[decisions/260904_one-reaper-one-fold|one-reaper-one-fold]]).
- `Returned(ix, observation)`: a thread stage's own report, sent as its last act or, if it unwinds, by its `SettleOnDrop` as an unreported panic. No stage index can go silent.
- `Wrote(ix)`: the sentinel heard a write on an edge whose reader is gone.
- `Cancelled(cause)`: a cause on the run's scope stronger than the teardown so far. Only `recv` mints it, reading the scope before each wait of at most `POLL_SLICE`, so a stop is read cooperatively.
- `AnchorDied` and `Heard(signal)` (Unix): the anchor's death, and a signal it swallowed.

A stop is not an event: both wait paths — the reaper's scan for a watched child and a blocking `reap` for a directly awaited child — answer a stop with `SIGCONT` and post nothing ([[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]). The signal goes to the child and, when the child sits in a process group other than ral's own, to that group as well, because a stop usually strikes a whole group and a child resumed alone would wait on a stopped descendant; a child sharing ral's own group is resumed alone so ral's group is never signalled whole. The pipeline anchor ignores the terminal's three stop signals, so only `SIGSTOP` can stop it; Windows has no stops. The collector holds no sender, so a `recv` that returns `None` with a stage still live means every producer of that stage is gone; the stage then folds as unreported and re-raises like a panic, never as an absence.

## `step` is pure; effects are interpreted

- `step(state, event)` never blocks, kills or signals. It files observations and returns at most one `Effect`, `KillStage(ix)` or `CancelAll { cause }`; its one direct act is striking a heard key on the run's node.
- `drive` is `while live() { recv; step; run }`. A pipeline is finished exactly when no stage handle is left, so completion is a state, not a flag, and the corner cases are a transition table testable by feeding `step` events.
- `Wrote(ix)` yields `KillStage(ix)` only while stage `ix` is still unsettled, so a stage that already finished keeps its outcome.
- A stage's escape tears the pipeline down: a `Returned` carrying an `exit`, or a stop the collector did not cause, yields `CancelAll` with its cause (`Cancelled` for an `exit`). A panic yields `CancelAll { Aborted }`.
- Reader-gone has two halves ([[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]]). The arm is derived from state: before every wait, `sweep_edges` arms each live writer whose reader is filed or never launched. The kill is `step`'s, on `Wrote`.

## `fold` and forgiveness

`CollectState::fold` is the one place `&mut Shell` reaches an external's settlement.

- It opens with `vacate`: every key the ended anchor reported is struck, and the terminal is reclaimed once no stage is live, before any pump is joined ([[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]]).
- Stages fold in launch order, so which stage the collector killed first never changes which failure is reported. Audit fragments are merged before the verdict is ranked, so a failing stage still contributes what it observed.
- The verdict is the strongest break by `Break::rank`: a reader-gone stop naming a node ranks 0, then `Error < Exit < Stopped c`, stops by cause, ties to the earlier stage. The pipeline's value is the last `Ok`, the final stage's whenever it is `Ok`.
- A panic is re-raised on the run thread after the fold, where the top restores its checkpoint.
- With no stage halted, the teardown's own cause is the verdict, so a teardown every stage survived as a clean EOF still ends the pipeline stopped. It names an owner only when the cause in force on the scope is the teardown's.

The collector consumes a stop or death only when its own act caused it ([[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]]):

- A thread stage's stop that names the stage's own node is forgiven by `StageObservation::forgiven`, whatever its cause; the audit is kept. A stop naming another node, or a cleanup that halted on anything else, is forwarded.
- An external's death is forgiven by `Settlement::observe` when it is a death by the cause the collector sent that stage (`sent`). A cause in force that the collector did not send is not, and `drained` counts a reader-gone cause on the scope for nothing, since it names a collector above.
- A cleanup failure of a command's domain displaces success or the program's own error, which it keeps as context; beside an exit or a stop it goes to the session's notices ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).

## A lone command

`CollectState::lone` is a collector of one external. `settle_lone` reclaims the terminal first, hearing the key the leader died of, since no anchor reports one; then `drained` disposes of the domain and joins the pumps; then the owned group handle is dropped; then the ending is read once against what was sent and the current scope.

## Teardown

`CollectState::cancel_all(cause)` is a teardown, the order of [[invariants/a-teardown-kills-before-it-joins|a-teardown-kills-before-it-joins]]:

1. `escalate` writes the cause on every live stage in one sweep, monotonically, so cleanups share one strike. An external is untouched: a process hears a cancellation only as a signal.
2. The grace signal (`send_grace_signal`), once per address, where `grace_signal(cause)` has one (none for `ReaderGone` and `Aborted`), then a wait of at most `TEARDOWN_GRACE`, filing events as they arrive. If a stronger cause arrives during a teardown wait, `drain_while` escalates, and sends the new cause's grace signal where it differs from the one sent. A key the tty already delivered leaves out the pipeline's own addresses.
3. Unless the cause is `Aborted`, a wait for live thread stages, bounded by the run's cleanup grace, since one may be in a shielded cleanup whose children share the group.
4. `kill_live`: `SIGKILL` through the owned group handle, else by pid; each envelope through its payload handle; every stage's guest domain, live or filed.
5. An unbounded drain of the remaining events.

- A teardown cuts nothing at an edge, so the sweep leaves the sentinel unmarked: a shielded cleanup upstream of a dead reader is neither blocked nor cut.
- A launch that fails part-way is `roll_back`: `cancel_all` under the cause in force, else `Cancelled`, then the join as for any pipeline. The launch's failure is the verdict.
- A dropped collector with a stage unobserved writes `Terminated` on every live thread stage, runs `kill_live` and joins no pump; each unobserved thread stage cancels and joins itself in its own `Drop`. A stage handle drops its edge hold before it joins, so a writer blocked on that edge fails on the broken pipe instead of holding the join.
- The anchor is reaped last, when the last handle on its group drops ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).

## Windows

- The anchor leads a Job Object that every stage joins; it witnesses nothing, since Windows has no group-wide delivery to hear, and swallows every console event.
- The grace is Ctrl-Break to each member of an owned group (`GroupHandle::interrupt`); a pid address is killed at once.
- `drain_job` waits, a slice at a time, for every member to leave the job, a leader's descendants included, and kills it once under a cause in force. A lone command's job is drained between `drive` and `settle_lone`.
- The last handle's drop closes the job, and `KILL_ON_JOB_CLOSE` kills any member left.

See also [[decisions/260902_stages-are-threads|stages-are-threads]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]], [[decisions/260905_one-delivery-path|one-delivery-path]], [[internals/cancellation|cancellation]], [[map/core/exec|exec]].
