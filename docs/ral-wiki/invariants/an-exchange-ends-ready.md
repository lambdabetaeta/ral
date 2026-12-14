# An exchange ends with a new turn admissible, or the session unavailable

**An exchange ends with a new turn admissible or with the session latched unavailable; only outstanding tool calls block a prompt.**

An exchange is one input taken through its nudge continuations.

## Why

- Admissibility is weaker than the resting state `ReadyForUser`. Work the model never replied to is abandoned by the next prompt, not closed by a fabricated reply, so the judge admits a prompt, a steering line, an import, a `/clear` and a `/rewind` in every state but one.
- That one state is `AwaitingToolResults`: the answer to a tool call is owed, and a dangling tool-call block is not a legal request.
- Every way an exchange can end repairs that state with `quiesce` ([[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]]) or fails to record it. A failure to record latches the writer and ends the session; no provider work starts from it ([[invariants/a-failed-append-ends-the-session|a-failed-append-ends-the-session]]).
- A reply cut short with tool calls captured dispatches them and continues; returning there would leave the session awaiting results with no one to supply them.
- Admissibility is sequencing only: what the next message may be is [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].

## Where

- `admits_new_turn` (`exarch/src/record/context/state.rs`) is true in every state but `AwaitingToolResults`. `admissible`, which judges a record on replay, and `Context::is_ready`, which the live writer asks, both read it, so a live session and a replayed log cannot disagree.
- `settle_turn` dispatches the calls of a truncated reply (`exarch/src/agent/deliberate.rs`).
- `Agent::deliberate` calls `abort_unready` on every return, and `attempt` after an unwind; `AgentLog::reopen` quiesces a log that resumes unready (`exarch/src/agent/deliberate.rs`, `exarch/src/agent/attend.rs`, `exarch/src/record/session.rs`).
- Tests: `quiesce_answers_tool_calls_that_never_ran_and_nothing_else`, `abandoned_work_is_kept_whole_and_read_whole` (`exarch/src/record/session/tests.rs`); `failed_mandatory_repair_ends_the_child_not_its_parent` (`exarch/src/agent/attend/tests.rs`); `truncated_with_tool_calls_runs_and_continues` (`exarch/src/agent/deliberate/tests/scripted.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]].
