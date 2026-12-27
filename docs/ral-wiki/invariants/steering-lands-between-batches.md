# Steering lands between batches

**A queued prompt enters the transcript only after every call of the pending tool batch has its result, and a cancelled batch admits none.**

## Why

A provider requires every tool call of an assistant message to be answered before any user message follows. A prompt appended inside the batch would break that, and one that stopped the batch's later calls would discard work the model had already issued. So queued input steers the next assistant step, never the calls already issued.

## Where

- `answer` in `exarch/src/agent/deliberate.rs` finishes the batch and stops on loss, cancellation or reply before draining. `AgentMailbox::drain` offers only the prefix before the first rewrite command (`exarch/src/bus/mailbox/next.rs`).
- `OfferedItems::take_steering` (`exarch/src/bus/mailbox/offered.rs`) prepares the records unlocked, then rechecks cancellation under the run lock and commits one line with the surviving posts and exactly their records.
- Pinned by `steering_context_and_open_take_in_order_between_requests` (`exarch/src/agent/deliberate/tests.rs`), `a_cancelled_exchange_does_not_take_steering` (`exarch/src/bus/mailbox/tests/queue.rs`) and `recall_during_steering_preparation_leaves_only_the_peers_line` (`exarch/src/bus/mailbox/tests/offered.rs`).

## See also

[[decisions/260616_tool-boundary-steering|tool-boundary-steering]], [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].
