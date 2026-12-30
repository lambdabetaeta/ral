---
verified_at_commit: a20913dfd
verified_at_date: 2026-12-30
anchors: [Event, Effect, step, CollectState, CollectState::fold, CollectState::vacate, CollectState::settle_lone, CollectState::cancel_all, CollectState::kill_live, StageObservation, ExternalEnd::observe, drained]
---

# The pipeline collector

**One collector settles a pipeline by a pure fold over lifecycle events, forgives only what it caused, and tears down by killing everything before joining anything.**

Every external, in a pipeline or alone, is waited by one collector. A standalone command is a pipeline of one: it differs only in where its child landed (a group of its own, its enclosing stage's, or ral's), which decides what the collector may address ([[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]). How the pipeline is built and connected is [[internals/pipeline-execution|pipeline-execution]].

## One channel of events

Every lifecycle edge arrives as one `Event` on one channel. `Event` has six variants:

- `Ended(ix, outcome)`: an external's raw exit, posted by the reaper's watch. Filing it (`file_external_end`) consumes a wrapped stage's payload group and kills what the stage left there, the moment at which a private pid namespace would have ended it and so before the terminal returns or a drain is joined; what a guest's domain holds is spared for the session to adopt.
- `Returned(ix, observation)`: a thread stage's own report, sent as its last act or, if it unwinds, by its `SettleOnDrop` as an unreported panic. No stage index can go silent.
- `Wrote(ix)`: the sentinel read a byte past its snapshot on an abandoned edge.
- `Refused(error)`: an abandoned edge got no sentinel, outside a teardown. Its writer might block for ever, so `step` keeps the error for `fold` and answers `CancelAll { Cancelled }`. Only `recv` mints it. During a teardown a refusal is passed over: the waits are bounded and end in a kill.
- `Cancelled(cause)`: a cause on the run's scope stronger than the teardown so far. Only `recv` mints it, reading the scope before each wait of at most `POLL_SLICE`, so a stop is read cooperatively.
- `AnchorDied` (Unix): the anchor's death. The signals that it swallows are no events: their reader strikes the run's node.

A stop is not an event: both wait paths — the reaper, for a watched child, and a blocking `reap` for a directly awaited child — answer a stop with `SIGCONT` and post nothing ([[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]). The signal goes to the child and, when the child sits in a process group other than ral's own, to that group as well, because a stop usually strikes a whole group and a child resumed alone would wait on a stopped descendant; a child sharing ral's own group is resumed alone so ral's group is never signalled whole. The pipeline anchor ignores the terminal's three stop signals, so only `SIGSTOP` can stop it; Windows has no stops. The collector holds no sender, so a `recv` that returns `None` with a stage still live means every producer of that stage is gone; the stage then folds as unreported and re-raises like a panic, never as an absence.

## `step` is pure; effects are interpreted

- `step(state, event)` never blocks, kills or signals. It files observations and returns at most one `Effect`, `KillStage(ix)` or `CancelAll { cause }`.
- `drive` is `while live() { recv; step; run }`. A pipeline is finished exactly when no stage handle is left, so completion is a state, not a flag, and the corner cases are a transition table testable by feeding `step` events.
- `Wrote(ix)` yields `KillStage(ix)` only while stage `ix` is still unsettled, so a stage that already finished keeps its outcome.
- A stage's escape tears the pipeline down: a `Returned` carrying an `exit`, or a stop the collector did not cause, yields `CancelAll` with its cause (`Cancelled` for an `exit`). A panic yields `CancelAll { Aborted }`.
- Before waiting, `sweep_edges` arms each live writer whose reader is filed or never launched. Raw descriptors rely on `Wrote → KillStage → StageHandle::cut`; a managed sink can strike the stage's node without that cue ([[internals/pipeline-execution|pipeline-execution]]). On Windows `recv` interrupts the live threads before each slice, each only if its call in flight runs under a cause, one a sink struck included; the interrupt returns before the stage blocks again, so the collector goes on hearing events and deadlines ([[internals/cancellation|cancellation]]).

## `fold` and forgiveness

`CollectState::fold` is the one place `&mut Shell` reaches an external's settlement.

- `join` runs `drive`, then `vacate`, then `end_anchor`, then `fold`. `vacate` consumes the terminal guard, once no stage is live, before drain settlement, denial lookups and the fold's observation callbacks. On Unix ending the anchor closes its release pipe and joins its report reader. A confined last stage has a loan of its own (`LiveExternal::terminal`), which filing its end reclaims against its death, though earlier stages live. The anchor outlives the loan, so every key is heard by it or by ral, and what it heard is known before the fold. A key ends the last stage as it strikes, so `drive` may see that end first and stop; `join` then runs `cancel_all` under the cause, which kills what the stages left behind. The order does not govern callbacks inside a running thread stage ([[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]]).
- Ending reports does not release group identity. The collector retains its owned group handle through settlement, with an unreaped leader watch on Unix or a Job on Windows. An ordinary drain join can still kill that owned group; a joining collector does not acquire that authority.
- Stages fold in launch order, so which stage the collector killed first never changes which failure is reported. Audit fragments are merged before the verdict is ranked, so a failing stage still contributes what it observed.
- After all rows of the trail, `fold` settles by the verdict what each stage staged by a `>` that was its last act, in the order of the stages ([[invariants/a-redirect-replaces-only-if-all-ended-well|a-redirect-replaces-only-if-all-ended-well]]). A panic drops them.
- The verdict is the strongest break by `Break::rank`: a reader-gone stop naming a node ranks 0, then `Error < Exit < Stopped c`, stops by cause, ties to the earlier stage. The pipeline's value is the last `Ok`, the final stage's whenever it is `Ok`.
- A panic is re-raised on the run thread after the fold, where the top restores its checkpoint.
- With no stage halted, the teardown's own cause is the verdict, so a teardown every stage survived as a clean EOF still ends the pipeline stopped. It names an owner only when the cause in force on the scope is the teardown's.

The collector forgives thread stops by node identity and external deaths by the cause it sent ([[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]]):

- A thread report is filed with the stage's node identity, not a sent cause. Its named stop is forgiven regardless of which permitted writer raised the cause; the audit is kept. A stop naming another node is forwarded.
- An external death is attributed once, using the sent cause and the scope resampled after drain settlement. A reader-gone cause on the scope alone does not establish attribution or select a finite finish. For an external, the ordinary drain operation is an EOF join; `sent == ReaderGone`, or a teardown with no cause on the scope, selects a finite finish, regardless of the raw death or eventual verdict. Domain disposition can require hand-off instead ([[internals/output-capture-and-detachment|output capture and detachment]]).
- Before constructing records, run output that found no reader becomes an unowned reader-gone stop, unless a stronger break stands; any other delivery failure, of a finite prefix or of a whole stream, replaces success (including a forgiven reader-gone death) or a named reader-gone stop. It becomes an error of reading the pipe, or of writing the stream where its destination refused it, with command context and provenance. A program error keeps its reason and exit status, with delivery failure as context; an exit or stronger stop wins, even if subsequently forgiven.
- Domain cleanup is separate and applied after delivery. Its failure displaces success or an error, which it keeps as context; beside an exit or a stop it goes to the session's notices.

## A lone command

`CollectState::lone` is a collector of one external. `settle_lone` reclaims the terminal against the leader's recorded death, since no anchor reports a key. If the command died and a cause is then in force, it kills the group, as `join` does a pipeline's; a command that caught the key or ended by itself leaves its group alone. It uses the same drain and domain settlement, releases the owned group handle, then classifies the ending and applies delivery and cleanup before returning. A confined command alone is collected the same way; inside a stage its group is a payload, killed as its end is filed.

## Teardown

`CollectState::cancel_all(cause)` is a teardown, the order of [[invariants/a-teardown-cancels-before-it-joins|a-teardown-cancels-before-it-joins]]:

1. `escalate` writes the cause on every live stage in one sweep, monotonically, so cleanups share one strike. An external is untouched: a process hears a cancellation only as a signal.
2. The grace signal (`send_grace_signal`), once per address of a live stage, where `signal_before_kill(cause)` has one (none for `ReaderGone` and `Aborted`), then a wait of at most `TEARDOWN_GRACE`, filing events as they arrive. If a stronger cause arrives during a teardown wait, `drain_while` escalates, and sends the new cause's grace signal where it differs from the one sent. A key the tty already delivered leaves out the pipeline's own addresses but not a child that left the group, while the terminal is lent: in the `cancel_all` that `join` runs after `vacate` the guard is gone, so what the stages left hears a Ctrl-C again, with `SIGKILL` right behind it.
3. Unless the cause is `Aborted`, a wait for live thread stages, bounded by the run's cleanup grace, since one may be in a shielded cleanup whose children share the group.
4. `kill_live`: `SIGKILL` at the same addresses, the owned group included: a live child that left that group is killed with the group it leads ([[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]); each live wrapped stage's payload group through its handle; and every guest domain, a filed stage's included.
5. An unbounded drain of the remaining events.

- Teardown arms sentinels without marking new dead edges and ignores their kill requests, so a shielded cleanup can still write on an edge abandoned during teardown.
- A launch that fails part-way is `roll_back`: `cancel_all` under the cause in force, else `Cancelled`, then the join as for any pipeline. The launch's failure is ranked first in the verdict: an exit or a stop of a stage outranks it, but an error, which may be a stage's answer to the teardown, does not hide it.
- A dropped collector with a stage unobserved writes `Terminated` on every live thread stage, runs `kill_live` and joins no pump; each unobserved thread stage cancels and joins itself in its own `Drop`. A stage handle drops its edge hold before it joins, so a writer blocked on that edge fails on the broken pipe instead of holding the join.
- The anchor is reaped last, when the last handle on its group drops ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).

## Windows

- The anchor leads a Job Object that every stage joins. It consumes console events without reporting them.
- The grace is Ctrl-Break to each member of an owned group (`GroupHandle::interrupt`); a pid address is killed at once.
- `drain_job` waits for every member to leave the job, a leader's descendants included, and kills it once under a cause in force. It waits at the job's completion port, so the last exit ends the wait, and reads the scope between slices. The port only wakes it: the job's own count of members decides, since a post is not promised, and the end of a job nested in this one is posted here too. A lone command's job is drained between `drive` and `settle_lone`.
- The last handle's drop closes the job, and `KILL_ON_JOB_CLOSE` kills any member left.

See also [[decisions/260902_stages-are-threads|stages-are-threads]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]], [[internals/cancellation|cancellation]], [[map/core/exec|exec]].
