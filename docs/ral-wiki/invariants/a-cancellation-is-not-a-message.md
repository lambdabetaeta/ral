# A cancellation is not a message

**Cancellation travels on scopes; an agent's mailbox input has no cancellation arm.**

## Why

- A message is queued, ordered and taken at a boundary. A cancellation that rode the queue would wait behind the very work it should end.
- A scope is read cooperatively at every poll, so a stop lands inside an exchange without the agent having to receive anything ([[internals/cancellation|cancellation]]).
- Stop and end act on the agent's own scope nodes under the cell lock; a session command that ends a life (`/close`) is a command taken only at an exchange boundary, not an input that cancels one.

## Where

- `Input` has the arms `Human`, `Task`, `Message`, `Child`, `Wakeup` and `Surface`; `Command` has `Read`, `Rewrite` and `Model` (`exarch/src/bus/mailbox.rs`).
- `Txn::stop` cancels the open exchange's scope with `Interrupted`; `AgentAddress::end` and the mailbox's drop cancel the home scope; `Rewrite::Close` runs only at the exchange boundary (`exarch/src/bus/mailbox.rs`, `exarch/src/agent/command.rs`).
- Not mechanically enforced beyond the shape of `Input`: a review rule for any new arm.

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
