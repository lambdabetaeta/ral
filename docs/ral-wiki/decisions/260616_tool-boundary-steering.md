---
status: active
verified_at_commit: 1a800c9be
verified_at_date: 2026-12-22
anchors: [AgentMailbox::drain, AgentMailbox::next, Hand::take_steering, Agent::answer, AgentLog::append_steering, run_batch]
---

# Tool-boundary steering for the prompt queue

**A queued prompt enters the transcript at the first whole tool-result batch boundary, never inside a batch.**

## Context

A human types while the agent works. The provider protocol requires every tool call of an assistant message to be answered before any user message follows, so input cannot land inside a pending batch. Waiting for the exchange to end wastes the steering, so the earliest safe point is the end of the batch.

## Decision

- After the batch is answered, a live exchange without cancellation or a staged reply drains its mailbox and appends each queued prompt as a model-visible steering line before the next provider request ([[invariants/steering-lands-between-batches|steering-lands-between-batches]]). Taking the posts and recording their steering rows is one line of the record.
- Queued input steers the next assistant step; it does not stop the later calls of the batch the model already issued. The batch runs in order, with the result of each call recorded before the next starts.
- Each agent drains its own mailbox; sub-agents never consume another agent's queue.
- A prompt not drained mid-exchange reaches the model at the exchange boundary (`AgentMailbox::next`), oldest first.
- A session read (`/new`, `/branch`, `/context`, `/resources`) drains at the same boundary and runs at its place in the typed order, each delivery around it landing as a steering line of its own. A rewrite (`/clear`, `/evict`, `/rewind`, `/close`) waits for the exchange boundary and holds everything typed after it.
- The exchange still ends ready for the user ([[invariants/an-exchange-ends-ready|an-exchange-ends-ready]]).

## Rejected

- **Drain inside the batch.** A prompt between a tool-call message and its results breaks the provider protocol; one that cancelled the batch's remaining calls would discard issued work.
- **Drain only at the exchange boundary.** Steering would arrive after the work it was meant to redirect.

## Where

- `exarch/src/bus/mailbox/next.rs`: `AgentMailbox::drain` lends reads and deliveries in typed order and stops at a rewrite; `AgentMailbox::next` is the exchange boundary. `exarch/src/bus/mailbox/hand.rs`: `Hand::take_steering`.
- `exarch/src/agent/deliberate.rs`: `Agent::answer` runs the batch, returns on loss, cancellation or reply, then walks the drained arrivals in order, running a read and taking a delivery as steering.
- `exarch/src/bus/session.rs`: `AgentLog::append_steering` carries the harness's own notices. A steering row is admitted only while an assistant reply is awaited; the final tool result makes that state available.
- Tests: `a_read_queued_mid_exchange_runs_at_the_tool_boundary_ahead_of_the_next_step` and `a_read_queued_after_a_prompt_runs_after_it_lands` (`exarch/src/agent/deliberate/tests.rs`); `a_cancelled_exchange_does_not_take_steering` (`exarch/src/bus/mailbox/tests/queue.rs`).
