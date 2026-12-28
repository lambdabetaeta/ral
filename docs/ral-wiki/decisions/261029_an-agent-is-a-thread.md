---
status: active
amended_by: [decisions/261029_a-frontend-holds-an-agent-directory, decisions/261218_a-location-makes-and-reaps, decisions/261221_one-log-per-run]
verified_at_commit: cafaf360e
verified_at_date: 2026-12-23
anchors: [Agent, AgentMailbox, AgentAddress, OfferedItems, Nursery, ChildThread, Dispatch, Run, AgentMailbox::deliver_report, Agent::end, signals::face]
---

# An agent is a thread

**An agent owns its conversation and shell on one joined thread; everything else is its state or a message to it.**

## Context

An attending thread, a registry entry and an enquiry snapshot must not each own the agent's facts. Ownership follows access: one thread holds what only it touches, and what other threads need to inspect or update lives with the run, which an address reaches.

## Decision

- **One owner.** The thread owns the context, engine, provider client, nursery and timers. The address retains immutable identity, not the attending thread or its engine; the queue and folded control state are the run's. Enquiries borrow the agent's body for one dispatch without borrowing or re-entering the engine.
- **The owner's acts belong to the owner's end.** The mailbox alone closes, answers for and writes as its agent, holds its name, and is not cloned; so to close or answer for a peer from an address does not compile. An address is what anyone may hold. To cut a root unwritten is the run's act, which a frontend's agent directory asks of it.
- **Scopes nest.** The run contains human roots; agents contain their helpers and exchanges. Stop cancels an exchange, not the agent's life. The host forwards ambient causes without driving exchanges.
- **An offer is not a take.** Offered input stays pending until the agent takes it with its effect, so it can still be withdrawn. An admission release is spent when the accepted input opens a job, not when it is offered. A job is a recorded busy period, not a cancellation scope.
- **Reply debt is mail state.** A helper owes while it is answering its parent or has a parent post pending. A root answers a taken submission without posting a report. When a helper pays a debt, its status and the parent's report are one decision. A joined helper's report remains admissible in the current epoch.
- **One lock for concurrent decisions.** Each operation on the run is one critical section. Certification, engine and provider work and joins happen outside it. Who is alive, and under what name, is under it too: `LiveAgent` is the one in-memory record of a living agent, so there is no directory to keep in step ([[invariants/one-lock-surrounds-the-run|one lock surrounds the run]]).
- **A life ends in one place.** `Agent::end` certifies the written close, or else cuts the root if the agent is still open under it, so that the first cause stands; it then cancels, joins helpers, retires the engine once and yields the teardown failures for the joiner. It may be asked twice, and dropping an agent asks. Death is a live notification, distinct from durable status; it precedes the parent's join notice.

## Rejected

- **One shared agent object plus thread-local and registry mirrors.** An address needs to read the run's state, not to share ownership of the thread's resources. A registry of names and addresses beside the run, with a lock of its own, was built and removed: it had to be made to agree with the live agent state.
- **A shared child-status cell with a token per request.** Pending mail and the latest durable status already determine debt and its resolution.
- **A per-turn event channel with a separate helper path.** The host consumes one fleet feed without making a helper's lifetime depend on a turn's receiver.
- **Tool calls staged on a background thread and joined before the turn continues.** Calls answer in order; starting a helper returns a birth receipt, not a join.

## Consequences

- Commands and join notices do not open jobs. A resting helper refuses peer input; a working helper can accept it. Idle expiry is a decision under the same rules as a racing post, not an independent timer-owned close.
- Engine replacement is distinct from agent lifetime and requires the location's certified end ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]).
- Frontends observe completion; the host joins its roots ([[decisions/261029_a-frontend-holds-an-agent-directory|a-frontend-holds-an-agent-directory]]).

## Where

- `exarch/src/agent.rs`, `exarch/src/agent/{attend,spawn,nursery,enquiry}.rs`, `exarch/src/agent/build/lifecycle.rs`: `Agent`, `Agent::end`, `Nursery`, `ChildThread`, `Dispatch`, `finish`.
- `exarch/src/bus/mailbox.rs`, `exarch/src/bus/mailbox/{decision,offered,next}.rs`: `AgentMailbox`, `AgentAddress`, `OfferedItems`, `AgentMailbox::deliver_report`; `exarch/src/bus/run.rs`: `Run`; `exarch/src/record/mail.rs`: `Mail::owes`.
- `exarch/src/agent/fleet.rs`: `Fleet::join_children`; `exarch/src/signals.rs`: `signals::face`.
