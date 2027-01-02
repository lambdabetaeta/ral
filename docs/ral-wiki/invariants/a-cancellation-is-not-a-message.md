# A cancellation is not a message

**Cancellation travels on scopes; an agent's mailbox input has no cancellation arm.**

## Why

- A message is queued, ordered and taken at a boundary. A cancellation that rode the queue would wait behind the very work it should end.
- A scope is read cooperatively at every poll, so a stop lands inside an exchange without the agent having to receive anything ([[internals/cancellation|cancellation]]).
- A Stop and a dismissal are rows, and cancel a scope under the exarchate's lock, just before they are written; neither is an input.

## Where

- `Sender` has the arms `Human`, `Agent`, `Report`, `Surface`, `Wakeup`, `Server`, `Command`, `Answer` and `Seed`; `Command` holds an `AgentCommand` (`exarch/src/record.rs`).
- `Guard::strike` cancels what is in hand with `Interrupted` (`exarch/src/exarchate/mailbox/ops.rs`). `Guard::dismiss` strikes what those it dismisses have in hand; a close, clear or rebind certifies its line, cancels the closed agents' home scopes and wakes their owners (`exarch/src/exarchate/mailbox/decision.rs`); `Exarchate::{exit_root, end}` cancel a root or the exarchate (`exarch/src/exarchate/state.rs`).
- Not mechanically enforced beyond the shape of `Sender`: a review rule for any new arm.

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
