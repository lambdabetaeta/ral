# Steering lands between batches

**A queued prompt enters the transcript only after every call of the pending tool batch has its result, and a cancelled batch admits none.**

## Why

A provider requires every tool call of an assistant message to be answered before any user message follows. A prompt appended inside the batch would break that, and one that stopped the batch's later calls would discard work the model had already issued. So queued input steers the next assistant step, never the calls already issued.

## Where

- `answer` in `exarch/src/agent/deliberate.rs` finishes the batch and stops on loss, cancellation or reply before draining. `AgentMailbox::drain` lends only the prefix before the first rewrite command (`exarch/src/bus/mailbox/next.rs`).
- `Hand::take_steering` (`exarch/src/bus/mailbox/hand.rs`) prepares the records unlocked, then rechecks cancellation under the run lock and commits one line with the surviving posts and exactly their records.
- Pinned by `a_read_queued_mid_exchange_runs_at_the_tool_boundary_ahead_of_the_next_step` (`exarch/src/agent/deliberate/tests.rs`), `a_cancelled_exchange_does_not_take_steering` (`exarch/src/bus/mailbox/tests/queue.rs`) and `recall_during_steering_preparation_leaves_only_the_peers_line` (`exarch/src/bus/mailbox/tests/hands.rs`).

## See also

[[decisions/260616_tool-boundary-steering|tool-boundary-steering]], [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].
