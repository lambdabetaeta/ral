# Steering lands between batches

**A queued prompt enters the transcript only after every call of the pending tool batch has its result, and a cancelled batch admits none.**

## Why

A provider requires every tool call of an assistant message to be answered before any user message follows. A prompt appended inside the batch would break that, and one that stopped the batch's later calls would discard work the model had already issued. So queued input steers the next assistant step, never the calls already issued.

## Where

- `answer` in `exarch/src/agent/deliberate.rs` finishes the batch and stops on loss, cancellation or reply before draining. `AgentMailbox::drain` lends only the prefix before the first rewrite command.
- `Hand::take_steering` in `exarch/src/bus/mailbox.rs` rechecks cancellation under the cell lock. It commits one line with the surviving posts and exactly their prepared steering records.
- Pinned by `a_read_queued_mid_exchange_runs_at_the_tool_boundary_ahead_of_the_next_step` (`exarch/src/agent/deliberate/tests.rs`) and `drain_takes_messages_batches_reads_and_wakeups_until_the_first_rewrite` (`exarch/src/bus/mailbox/tests/queue.rs`).

## See also

[[decisions/260616_tool-boundary-steering|tool-boundary-steering]], [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].
