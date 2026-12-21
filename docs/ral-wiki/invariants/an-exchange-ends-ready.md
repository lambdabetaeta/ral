# An exchange ends with a new turn admissible, or the session unavailable

**An exchange ends with a new turn admissible or with the session latched unavailable; only outstanding tool calls block a prompt.**

An exchange is one input taken through its nudge continuations.

## Why

- Admissibility is weaker than the resting state `ReadyForUser`. Work the model never replied to is abandoned by the next prompt, not closed by a fabricated reply, so the judge admits a prompt, a steering line, an import, a `/clear` and a `/rewind` in every state but one.
- That state is `AwaitingToolResults`: a dispatch does not answer the call, and a dangling tool-call block is not a legal request.
- An exchange that ends with unanswered calls discharges them with `quiesce` ([[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]]), unless the life is unavailable ([[invariants/a-failed-append-ends-the-session|writer failure]]).
- A reply cut short with tool calls captured dispatches them and continues; returning there would leave the session awaiting results with no one to supply them.
- Admissibility is sequencing only: what the next message may be is [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].

## Where

- `admits_new_turn` (`exarch/src/record/context/state.rs`) is true in every state but `AwaitingToolResults`. `transition`, which judges a record on replay, and `Context::is_ready`, which the live writer asks, both read it, so a live session and a replayed log cannot disagree.
- `settle_turn` dispatches the calls of a truncated reply (`exarch/src/agent/deliberate.rs`). The next accepted input's take-up already contains its `UserPrompt`; `deliberate` starts from that commit.
- `Agent::deliberate` calls `abort_unready` on return and `Agent::attempt` after an unwind (`exarch/src/agent/deliberate.rs`, `exarch/src/agent/attend.rs`); `recover::maintenance` quiesces an unready recovered context (`exarch/src/record/recover.rs`).
- Tests: `quiesce_answers_tool_calls_that_never_ran_and_nothing_else`, `abandoned_work_is_kept_whole_and_read_whole` (`exarch/src/record/session/tests.rs`); `truncated_with_tool_calls_runs_and_continues` (`exarch/src/agent/deliberate/tests/scripted.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]].
