---
status: active
amended_by: [decisions/261029_a-frontend-holds-a-port, decisions/261218_a-location-makes-and-reaps]
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
anchors: [Agent, AgentMailbox, AgentAddress, Hand, Nursery, Joined, Dispatch, Barrier, Txn, ControlState, Agent::teardown, forward_ambient]
---

# An agent is a thread

**An agent owns its conversation and shell on one joined thread; everything else is its state or a message to it.** Hosts gate admission and observe records; they do not drive exchanges.

## Context

An agent's facts kept in several places (an owner, a registry entry, an enquiry snapshot) drift apart, and a child's progress kept as a status cell shared between parent and child needs a debt token per request. The alternative is a split along who may touch what: one owner thread holds what only it touches, and the one shared face is an address into a cell holding what others must read. Every enduring fact in the cell is a fold of the agent's log ([[design/agents|agents]]).

## Decision

The mechanism of each law is in [[internals/agent-lifecycle|agent-lifecycle]].

- **One owner.** The attending thread owns the context and the resources (engine, client, nursery, timers). An address shares immutable identity and one locked cell, whose control state is the product of the mail, schedule and model folds. The address retains neither the attending thread nor its engine.
- **Scopes nest.** The human's life is the fleet root, containing its children's lives; a parent's life contains its helpers'; each life contains its exchanges. Stop cancels only an exchange, with `Interrupted`; stronger gestures end lives. Cancellation never resets. `` exarch-agents `stop `` targets a descendant's exchange; `` `dismiss `` ends and joins only one's own helper.
- **A life ends whole.** Teardown joins helpers before ending its engine. `Joined` joins on drop, and the field order of `Agent` drops the life-ending mailbox, then the body's nursery, then the engine, then the name, on unwind too. `Host::end` and `Host::drop` end and join every child of the human; no thread is detached.
- **Jobs are linear.** A job is an agent's recorded busy period, not a cancellation scope. Under the cell lock, `Control::JobOpened` names it by its commit number and `JobSettled` clears it only with an empty queue and nothing pending. Stop takes the same lock, marks the open job stopped and cancels its latest exchange; human gestures also recall queued text in that critical section, while the stop enquiry and SIGINT leave it queued. A stale job id does nothing; a job with no settlement ended with its life.
- **A parent is owed a reply.** An agent that returns owes a report while it has taken up a parent's post since its last status or has one pending. A helper owes from its task's post; a returning child of the human owes from a human post; a conversing agent, human input to a helper, peer messages and wakeups create none. `Txn::report` commits `Control::Status`, retires schedules and withdraws queued wakeups, then posts `Child` to the parent iff the agent owed, under the helper's lock. The helper publishes its death, then queues its join last; a parent admits `Child` only from an adopted, unjoined helper.
- **Admission.** At rest `Free` admits any input, `Gated` admits one input per host release, and `Parent` admits the human and the parent. Commands, child reports and joins bypass the admission gate. Lending leaves a post pending until it is taken with its effect; recall can still withdraw it. Commands and joins do not open jobs; the release is spent only when an accepted input opens one. A resting helper refuses peer messages; a working one accepts them.
- **Borrowed dispatch.** The enquiry handler borrows the agent's body for the call without borrowing the engine. It can neither escape that dispatch nor re-enter the dispatching engine.
- **Teardown.** Ending a life reports `Failed` if a report is owed, joins helpers, retires the engine and returns the failures to the joiner. The name is removed before death is published, and the join is queued after it. A frontend's completion is observed, not polled ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]).
- **A helper's rest is bounded.** Under the mailbox lock, `next` ends a `Parent`-admitted life with `TimedOut` after its idle interval with no admissible input; a racing post either wins or is refused. The default is `HELPER_IDLE`, five hours, and `--helper-idle` overrides it.
- **Rest owes nothing.** An unjoined helper counts as pending exactly while its mail owes. Reporting holds its cell across the status commit and the parent post, so observing paid debt means the notice was delivered. A report after life ends withdraws every pending post: an ended, reported helper owes nothing, and the parent joins it in or out of a job.
- **Engines retire once.** An agent tracks its engine as an `EngineState`, so repeated teardown never retires one twice. A lost engine is replaced in place, and `/clear` and a rebind swap engines, each only over the outgoing engine's certified end ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]); an end that cannot be certified records `TeardownFailed` once, keeps it in the failures returned to `Host::end`, and ends the agent. An unwind drops an unended engine and the panic is the failure; a thread that fails to start tears the agent down on the caller.
- **Reminders.** At the end of an exchange an owing agent is reminded to reply only when it is quiet: no worker runs, no helper owes, no schedule is armed and no input is queued. The debt is read before the queue.

**Lock order:** descendant cell, ancestor cell, journal, bus channel. Names and the schedule registry's deadline heap are leaves. At most one mailbox is held, except a report from descendant to ancestor.

## Rejected

- **Background tool calls staged in a scoped thread** (a two-pass dispatch that joins before the turn continues). A batch runs in order and each call answers synchronously; a `spawn` answers with a start receipt, so nothing is joined at the batch.
- **A per-turn event channel with a separate path for background children.** The host owns one fleet feed, which each launched agent's log publishes to without acquiring a sender lease ([[internals/session-record|session-record]]).
- **An `Arc<Agent>` shared with a thread-owned avatar, mirrored by registry entries.** A registry entry needs only the address, not shared ownership of the attending agent.
- **A child's status as a debt carried by a shared cell** (`Working`, `Replied`, `Failed`, one token per request). A child's status is `Mail::status`, folded from `Control::Status`; a report is owed iff the agent returns and has taken up a parent's post since its last status or has one pending.

## Consequences

- **Ambient causes are forwarded by the host.** No engine faces process signals itself. The host registers `forward_ambient` and delivers an interrupt to every live root as that agent's Stop, and a shutdown as the fleet root's end ([[decisions/260706_signals-are-causes|signals-are-causes]]).
- **Terminal verdicts include recording.** The final `SessionEnded` append counts; a missing terminal completion is a failure, not a successful teardown. Headless observes helper panic verdicts received before the returning agent's report and stops consuming the feed after it; joined teardown failures still reach the process result.
- **Stop is below end.** Stop leaves helpers, schedules and loose shell workers alone; no key ends an agent ([[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]]).

## Where

- `exarch/src/agent.rs`, `exarch/src/agent/{attend,build,spawn,engine,location,nursery}.rs`: ownership, the attend loop, launch and engine retirement.
- `exarch/src/agent/{shell,enquiry}.rs`: the disjoint engine and body borrows in `Agent::ral` and `Dispatch`.
- `exarch/src/bus/{mailbox,barrier}.rs`, `exarch/src/record/control.rs`, `exarch/src/schedule.rs`: `AgentAddress`, `ControlState`, admission, jobs, Stop, reports and scheduled firing.
- `exarch/src/{host,port,signals}.rs`, `agent/fleet.rs`: the human's nursery, ports, forwarded signals and joins.
- `exarch/src/vm.rs` (`Guest::end`), `desktop/src/assistant/{gate,conversation}.rs`: gated jobs and machine recovery after joins.

## See also

[[design/agents|agents]], [[internals/cancellation|cancellation]], [[internals/session-record|session-record]], [[map/exarch/agent|agent]].
