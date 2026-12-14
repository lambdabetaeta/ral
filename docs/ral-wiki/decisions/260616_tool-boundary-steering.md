---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [AgentMailbox::drain, AgentMailbox::next, Agent::answer, AgentLog::append_steering, AgentLog::append_tool_results]
---

# Tool-boundary steering for the prompt queue

**A queued prompt enters the transcript at the first whole tool-result batch boundary, never inside a batch.**

## Context

A human types while the agent works. The provider protocol requires every tool call of an assistant message to be answered before any user message follows, so input cannot land inside a pending batch. Waiting for the exchange to end wastes the steering, so the earliest safe point is the end of the batch.

## Decision

- After every call of the assistant's batch has a real or cancelled result, the owner drains its mailbox and appends each queued prompt as a model-visible steering line before the next provider request ([[invariants/steering-lands-between-batches|steering-lands-between-batches]]).
- Queued input steers the next assistant step; it does not stop the later calls of the batch the model already issued. The batch runs in order, each call answered synchronously (a `spawn` answers with a start receipt), so there is nothing to serialise.
- Each agent drains its own mailbox; sub-agents never consume another agent's queue.
- A prompt not drained mid-exchange reaches the model at the exchange boundary (`AgentMailbox::next`), oldest first.
- A session read (`/new`, `/branch`, `/context`, `/resources`) drains at the same boundary and runs at its place in the typed order, each delivery around it landing as a steering line of its own. A rewrite (`/clear`, `/evict`, `/rewind`, `/close`) waits for the exchange boundary and holds everything typed after it.
- The exchange still ends ready for the user ([[invariants/an-exchange-ends-ready|an-exchange-ends-ready]]).

## Rejected

- **Drain inside the batch.** A prompt between a tool-call message and its results breaks the provider protocol; one that cancelled the batch's remaining calls would discard issued work.
- **Drain only at the exchange boundary.** Steering would arrive after the work it was meant to redirect.

## Where

- `exarch/src/bus/mailbox.rs`: `AgentMailbox::drain` takes reads and deliveries in typed order and stops at a rewrite; `AgentMailbox::next` is the exchange boundary.
- `exarch/src/record/session.rs`: `AgentLog::append_steering` admits a message only while an assistant reply is awaited; `AgentLog::append_tool_results` closes the batch first.
- `exarch/src/agent/deliberate.rs`: `Agent::answer` appends the results, returns on cancellation, then walks the drained arrivals in order, running a read and appending a delivery as steering.
- Tests: `a_read_queued_mid_exchange_runs_at_the_tool_boundary_ahead_of_the_next_step` and `a_read_queued_after_a_prompt_runs_after_it_lands` (`exarch/src/agent/deliberate/tests.rs`); `drain_takes_messages_batches_reads_and_wakeups_until_the_first_rewrite` (`exarch/src/bus/mailbox/tests/queue.rs`).
