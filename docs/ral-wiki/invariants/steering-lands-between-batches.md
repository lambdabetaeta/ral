# Steering lands between batches

**A queued prompt enters the transcript only after every call of the pending tool batch has its result, and a cancelled batch admits none.**

## Why

A provider requires every tool call of an assistant message to be answered before any user message follows. A prompt appended inside the batch would break that, and one that stopped the batch's later calls would discard work the model had already issued. So queued input steers the next assistant step, never the calls already issued.

## Where

- `AgentLog::append_steering` refuses unless the context awaits the assistant (`exarch/src/record/session.rs`), which holds only once `append_tool_results` has closed the batch.
- `answer` in `exarch/src/agent/deliberate.rs` appends the batch's results, returns on cancellation before draining, then takes arrivals in typed order through `AgentMailbox::drain`, which stops at the first rewrite command.
- Pinned by `a_read_queued_mid_exchange_runs_at_the_tool_boundary_ahead_of_the_next_step` (`exarch/src/agent/deliberate/tests.rs`) and `drain_takes_messages_batches_reads_and_wakeups_until_the_first_rewrite` (`exarch/src/bus/mailbox/tests/queue.rs`).

## See also

[[decisions/260616_tool-boundary-steering|tool-boundary-steering]], [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].
