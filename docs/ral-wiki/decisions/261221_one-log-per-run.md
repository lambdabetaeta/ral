---
status: active
verified_at_commit: 3c5f15b2ab7c7927404fcfb32f9ee3186ece26f9
verified_at_date: 2026-12-21
anchors: [RunLog, Log::append_locked, judge_rows, Forest, AgentAddress::close, Guards, Registry::exit_root, scan, admit_resume, reconcile]
---

# One log per run

**One run uses one log and one judge, so each surviving prefix preserves cross-agent decisions and can be recovered without replaying work.**

## Context

One host process owns every agent of a run, even when its engines live elsewhere. A birth, message, report or epoch can change several agents at once. Recording the participants independently leaves a crash free to preserve one side but not the other.

## Decision

- **A line decides for all its participants.** One append-only run log records both sides of a cross-agent decision on one line. The same whole-line judgment checks live appends, recovery scans and the recovery dry run against their pre-state. Control and transcript facts authorize the decision; presentation and forensic rows confer no authority.
- **An orderly end decides before cancellation.** A close or epoch closes every open descendant it supersedes on the deciding line. The append makes those lives unavailable for new work; certification precedes cancellation and joins. Every open helper thus belongs to its parent's current epoch.
- **A volatile fault cuts the human-root tree, not a durable life.** A compromised mailbox seals and cancels its tree without writing a close. A writer fault cuts the run. Neither turns resource teardown into a durable decision.
- **Recovery reconstructs facts, not executions.** It validates the prefix before mutation, then reconciles outstanding obligations before activating fresh engines. It does not rerun a dispatched call or open a job by reopening the run; work starts only on an explicit staged submission or later live input.

## Rejected

- **Per-agent logs with cross-file intents and compensations.** A prefix of each file is not necessarily a causal cut of the run. Recovery would need a separate protocol to discover and finish partially recorded decisions.
- **Closing only the poisoned agent on disk.** Its cell is no basis for a durable settlement, and an isolated close can strand open descendants under a closed ancestor. A volatile cut leaves an admissible prefix intact.

## Where

- `exarch/src/record/{seam,log,judge,forest}.rs`: `RunLog`, `Log::append_locked`, `judge_rows`, `Forest`.
- `exarch/src/bus/mailbox/{decision,guard}.rs`: `AgentAddress::close`, `Guards`; `exarch/src/agent/fleet.rs`: `Registry::exit_root`.
- `exarch/src/record/recover.rs`: `scan`, `admit_resume`, `reconcile`; `exarch/src/host.rs`: `Host::resume`.
