---
status: active
amended_by: [decisions/261029_a-frontend-holds-a-port, decisions/261218_a-location-makes-and-reaps, decisions/261221_one-log-per-run]
verified_at_commit: 4ed1aba61e8438a1e44efe6efa0a4225cb82e89c
verified_at_date: 2026-12-21
anchors: [Agent, AgentMailbox, AgentAddress, Hand, Nursery, Joined, Dispatch, Guards, AgentAddress::deliver_report, Agent::teardown, signals::face]
---

# An agent is a thread

**An agent owns its conversation and shell on one joined thread; everything else is its state or a message to it.**

## Context

An attending thread, a registry entry and an enquiry snapshot must not each own the agent's facts. Ownership follows access: one thread holds what only it touches, and an address reaches the shared cell that other threads need to inspect or update.

## Decision

- **One owner.** The thread owns the context, engine, provider client, nursery and timers. The address retains immutable identity and a cell with the queue and folded control state, not the attending thread or its engine. Enquiries borrow the agent's body for one dispatch without borrowing or re-entering the engine.
- **Scopes nest.** The run contains human roots; agents contain their helpers and exchanges. Stop cancels an exchange, not the agent's life. The host forwards ambient causes without driving exchanges.
- **A loan is not a take.** Lent input stays pending until the agent takes it with its effect, so it can still be withdrawn. An admission release is spent when the accepted input opens a job, not when it is lent. A job is a recorded busy period, not a cancellation scope.
- **Reply debt is mail state.** A helper owes while it is answering its parent or has a parent post pending. A root answers a taken submission without posting a report. When a helper pays a debt, its status and the parent's report are one decision. A joined helper's report remains admissible in the current epoch.
- **One order for concurrent decisions.** Acquire participating cells by ascending agent ID, then the log and publication queue. Install the accepted states and change their queues under the cells; release them before certification, engine or provider work, or joining. The name and timer registries do not enter cells while locked.
- **Teardown only retires resources.** After the life ends, its thread joins helpers, retires its engine once and returns teardown failures to the joiner. Death is a live notification, distinct from durable status; it precedes the parent's join notice.

## Rejected

- **One shared agent object plus thread-local and registry mirrors.** An address needs the shared cell, not shared ownership of the thread's resources.
- **A shared child-status cell with a token per request.** Pending mail and the latest durable status already determine debt and its resolution.
- **A per-turn event channel with a separate helper path.** The host consumes one fleet feed without making a helper's lifetime depend on a turn's receiver.
- **Tool calls staged on a background thread and joined before the turn continues.** Calls answer in order; starting a helper returns a birth receipt, not a join.

## Consequences

- Commands and join notices do not open jobs. A resting helper refuses peer input; a working helper can accept it. Idle expiry is a decision under the same rules as a racing post, not an independent timer-owned close.
- Engine replacement is distinct from agent lifetime and requires the location's certified end ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]).
- Frontends observe completion; the host joins its roots ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]).

## Where

- `exarch/src/agent.rs`, `exarch/src/agent/{attend,spawn,nursery,enquiry}.rs`: `Agent`, `Agent::teardown`, `Nursery`, `Joined`, `Dispatch`, `finish`.
- `exarch/src/bus/mailbox.rs`, `exarch/src/bus/mailbox/{decision,guard}.rs`: `AgentMailbox`, `AgentAddress`, `Hand`, `AgentAddress::deliver_report`, `Guards`; `exarch/src/record/mail.rs`: `Mail::owes`.
- `exarch/src/agent/fleet.rs`: `Fleet::join_children`; `exarch/src/signals.rs`: `signals::face`.
