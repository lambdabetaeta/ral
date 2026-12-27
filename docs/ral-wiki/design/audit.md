# Audit

**Execution is recorded as a flat trail of self-describing observations, ordered by settlement and nested by interval containment, owned by the lexically nearest delimiter.** `audit { body }` returns a report, `[outcome, trail]`: how the body settled, beside what its extent did. It is one of the [[design/control-operators|control operators]] because the trail lives in `Shell` state, not in any value the body could construct.

## One vocabulary

- Every fact is an `Observation`: an envelope of `site`, `start`, `end`, `dir` and `principal` around one `what`, a variant over `` `command | `write | `read | `grep | `check | `worker | `act ``. The kind is the tag; no `kind` string sits beside it to disagree with it.
- The surface rail, `ral --audit`'s JSON and the engine protocol's trail all project this one value, so a reader that handles one handles all.
- An observation carries only its own tag's fields. A `` `command `` carries `argv`, status and bytes, never a returned value. An optional field is a variant, `` `some `` or `` `none ``, never a missing key.
- `` `grep `` and `` `act `` are host-authored, stamped with the same site and principal as core's own: exarch's grep builtin raises `` `grep ``, and `` `act `` is reserved for harness acts and has no producer.
- `outcome` is `` `ok `` of the body's value or `` `err `` of exactly the record `try` hands its handler ([[decisions/261105_the-error-record|the error record]]); `try`, `poll` and `audit` report failure in one vocabulary. An `exit` and a stop are not failures and pass the report by ([[design/failure|failure]]).
- `succeeded $report` and `commands $report` in the prelude answer the two usual questions: did it work, and what ran.

## What is recorded

**Facts are recorded where they reach the world, once, typed as what they are.**

- A builtin application records nothing. `edit-hash` lands as the `` `write `` its commit produces (in the trail alone: its card is its own diff), `spawn` as its `` `worker ``, `==` as nothing; the effects a builtin has are the effects capability enforcement already judges, so the trail stays proportional to effects, not to reductions.
- A command observation is one ral-dispatched invocation, not a process census: `env /bin/echo hi` records `env`. What a descendant does is the business of the OS boundary ([[internals/capability-enforcement|capability enforcement]]).
- A redirect onto the discard device records no `` `write ``: it changed nothing. The guard and the one fan-out every redirect passes through ask the same predicate.
- A write's `old-bytes` is `` `none `` when the grant admits no read of the target; the write still lands, and the before-image is withheld at capture, never hidden by a renderer.
- A capability check is recorded only when it matters. A denied fs, exec, shell or editor check is one `` `check ``; a `deputy` check with decision `flagged` is recorded when a grant layer is pushed and when a run opens its trail. An admitted check has no representation: the command, read or write it let through already attests it. No flag turns this off, so an inner `grant` cannot hide a denial from the trail its caller opened.
- Under the `Bytes` capture policy every external's stdout and stderr are teed, pipeline stages included, into a retained prefix with a total counting every byte seen. The tee is not a gate: every byte still reaches its destination. A capture that fails to become its value drops its buffer ([[design/capture|capture]]); the trail is where those bytes survive.

## Ownership

**Two sites delimit a trail, and nothing else does:** an `audit { }`, and a run whose request asks for one, as `ral --audit` and exarch's tool call do.

- A delimiter opens a trail or finds one open, and everything its body observes lands in that same flat list. A delimiter is a collection boundary, not an entry in the trail.
- `within`, `grant`, `guard` and `try` delimit nothing. `try` names its failure from the error record and reads no observation, so it costs only its frame.
- Source nesting decides which trail an observation lands in, whichever thread or process produced it. A stage thread inherits the open policy, collects into its own trail and hands it back as a fragment its parent merges; a sandboxed child does the same. Transport never decides structure.
- **A gather's worker answers to the gather, not to whoever claims its result.** It collects under the policy open at its birth and leaves its trail with its group before it publishes its ending; `exit_worker_group` waits for every worker and then appends what they left, on return and on halt. Had the facts travelled with the result, a claim would decide what is known, and the losers of a `first-success` would leave no trace. So an `audit` inside a gather sees only its own thread, and to audit workers the gather goes inside the `audit`.
- Two workers leave nothing: a session worker, which may outlive every `audit` and would hold an unbounded trail, and one that ignores its cancellation past the grace.
- The delimiter that installed the trail drains and closes it on every exit, panics included; a nested delimiter reads back only its suffix. See [[invariants/only-the-opener-closes-a-trail|only the opener closes a trail]].
- Capture policy only widens within a scope (`Off < Bytes`): a nested request for `Off` cannot silence an enclosing `audit`'s byte tee.

## A dispatch answers with its ending and its trail

**An unwind discards bindings and keeps effects**, so what a dispatch owes its caller is a pair, `Ending × Trail`: the ending, and the trail its extent committed before it. An unwind, a cancel included, leaves already-pushed observations in place, so a struck dispatch still reports the prefix its extent committed.

- The dispatch is the one delimiter whose extent is not a closure. Its scope is held outside the `catch_unwind` that a panic escapes through, because the checkpoint a panic rolls back to does not cover the audit state. A panic reports `Panic` with an empty trail.
- The trail rides the engine report's terminal fact, projected through the protocol's first-order encoding; a value with no first-order encoding becomes a tagged `` `opaque `` variant, never a bare string and never a dropped observation. It is unbounded by declaration; the frame limit is the backstop, and every model-facing bound lives in the renderer.
- exarch's tool call asks for a trail with policy `Off`: observations for one dispatch, no byte tee. For a call refused or checked without evaluating, it replays the trail to its surface, which is how a check-time refusal reaches the rail; a call that ran is heard on the surface rail as it runs.
- The REPL asks for none: the surface rail already hears every observation, and a trail would only retain them until the run ends.

## Order and nesting

**Position is settlement, and nesting is containment.** An observation is appended when the fact it records becomes true: a command lands after the observations produced within its extent, a streaming write when its file opens. The order is post-order, the one order a flat list can carry without claiming a command finished before its inner work. This holds of one thread. A pipeline's stages follow one another in written order, and a gather's workers follow its own entries at its end, in birth order (`Enrolment::trails`, keyed by `WorkerId`), so a trail does not differ from run to run by who finished first; `start` and `end` say what ran at the same time.

- One observation's `start`..`end` interval contains another's exactly when its extent contained the other's. Containment needs no parent pointers, so it survives a fragment crossing a process boundary or merging out of order.
- Tail-recursive iteration adds no wrapper: a loop contributes one flat run of observations, matching how [[design/scoping|dynamic scope]] persists across tail calls.
- Every observation names its `principal` (the `USER` in force), so a transported fragment still names its actor.
- Every observation names its `dir` (the working directory in force when the effect began), so a relative argument or path is read where it was meant and the fact itself stays as it was written.

## Rejected

- Harness-side copies of the trail (an act ledger, a spawn-epoch clock, a timeout flag beside the ending): each approximated `Ending × Trail` and drifted from it.
- Observing every builtin application: the trail grows with reductions, not effects.
- A parent-pointer tree in place of a flat list with intervals: it must be rebuilt by whoever receives a fragment.
- A tail-keeping cap on the reported trail: worker births land early in an extent and would be the first evicted.

## See also

[[design/exec|exec]], [[design/failure|failure]], [[internals/a-run-end-to-end|a run, end to end]], [[map/core/shell-state|shell-state]] (the collector and fan-out files), `docs/SPEC.md` §13.
