---
status: active
amended_by: [decisions/261230_a-board-for-what-agents-say]
verified_at_commit: 58f68d0da
verified_at_date: 2026-12-30
anchors: [Exarchate, Line, Decision, Line::apply, Forest, AgentMailbox::close, Exarchate::cut_open, recover::scan, recover::admit, recover::plan]
---

# One log per exarchate

**One exarchate uses one log, one lock and one acceptance rule, so each surviving prefix preserves cross-agent decisions and can be recovered without replaying work.**

## Context

One host process owns every agent of an exarchate, even when its engines live elsewhere. A birth, post, report or epoch can change several agents at once. Recording the participants independently leaves a crash free to preserve one side but not the other. In memory, their states restate that one log.

## Decision

- **A line decides for all its participants.** One append-only log records both sides of a cross-agent decision on one line. A line is a typed decision, checked field by field against the pre-state, or a local batch of one agent; the same check serves live appends, recovery scans and the recovery plan. What agents say lies in a board beside the log, and a line names each post; no decision rests on the board. Control and transcript facts authorize the decision; presentation and forensic rows confer no authority.
- **One lock surrounds the exarchate.** The log is a plain value; one mutex holds it with the volatile part of every living agent. An operation checks, writes, folds and queues in one critical section.
- **An orderly end decides before cancellation.** A close or epoch closes every open descendant it supersedes on the deciding line. The append makes those lives unavailable for new work; certification precedes cancellation and joins. Every open helper thus belongs to its parent's current epoch.
- **A volatile fault cuts, without deciding.** A refused line cuts the human-root trees it names. A writer fault, or a panic under the exarchate's lock, cuts the whole exarchate: the lock guards one file and the state that restates it, so afterwards no root can be trusted. Neither writes a close or turns resource teardown into a durable decision.
- **Recovery reconstructs facts, not executions.** It validates the prefix before mutation, then writes the outstanding obligations as one batch, every prefix of it a valid log, before activating fresh engines. It does not rerun a dispatched call or open a job by reopening the exarchate; work starts only on an explicit staged submission or later live input.

## Rejected

- **Per-agent logs with cross-file intents and compensations.** A prefix of each file is not necessarily a causal cut of the exarchate. Recovery would need a separate protocol to discover and finish partially recorded decisions.
- **Separate logs for model context, screen and trace.** They need join keys, coupled rotation and a policy for half-failures, and can disagree; each is a projection of the one log.
- **A lock per agent.** One lock replaced it. A decision over several agents held several at once, which required an acquisition order, a re-entrancy check, rechecking a subtree after locking it, and polling to learn of another agent's change. The locks bought no separate failure domain for states that restate one file. The price of one lock is that every append wakes every parked owner; an exarchate has few.
- **Closing a faulted agent on disk.** A fault is no basis for a durable settlement, and an isolated close can strand open descendants under a closed ancestor. A volatile cut leaves an admissible prefix intact.

## Where

- `exarch/src/record/{decision,log,forest}.rs`: `Line`, `Decision`, `Line::apply`, `Log`, `Forest`.
- `exarch/src/exarchate/state.rs`: `Exarchate`, `Exarchate::cut_open`; `exarch/src/exarchate/mailbox/decision.rs`: `AgentMailbox::close`.
- `exarch/src/record/recover.rs`: `scan`, `admit`, `plan`; `exarch/src/host.rs`: `Host::resume`.
