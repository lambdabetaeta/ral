# A cancellation is not a message

**Cancellation travels on scopes; an agent's mailbox input has no cancellation arm.**

## Why

- A message is queued, ordered and taken at a boundary. A cancellation that rode the queue would wait behind the very work it should end.
- A scope is read cooperatively at every poll, so a stop lands inside an exchange without the agent having to receive anything ([[internals/cancellation|cancellation]]).
- A stop cancels the exchange's scope under the run lock; `/close` is a command taken only at an exchange boundary, not an input that cancels one.

## Where

- `Sender` has the arms `Human`, `Agent`, `Report`, `Surface`, `Wakeup`, `Command` and `Seed` (`exarch/src/record.rs`); `Command` has `ContextRead`, `ContextRewrite` and `Model` (`exarch/src/bus/mailbox.rs`).
- `LiveAgent::interrupt` cancels the open exchange with `Interrupted` (`exarch/src/bus/live_agent.rs`). A close, dismiss, clear or rebind certifies its line, cancels the closed agents' home scopes and wakes their owners (`exarch/src/bus/mailbox/decision.rs`); `Run::{exit_root, exit_run}` cancel a root or the run (`exarch/src/bus/run.rs`).
- Not mechanically enforced beyond the shape of `Sender`: a review rule for any new arm.

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
