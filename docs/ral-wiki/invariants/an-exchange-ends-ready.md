# An exchange ends with a new turn admissible, or the session unavailable

**An exchange ends with a new turn admissible or with the session latched unavailable; only outstanding tool calls block a prompt.**

An exchange is one input taken through its nudge continuations.

## Why

- Admissibility is weaker than the resting state `ReadyForUser`. Work the model never replied to is abandoned by the next prompt, not closed by a fabricated reply, so `accept` admits a prompt, a steering line, an import, a `/clear` and a `/rewind` in every state but one.
- That state is `AwaitingToolResults`: a dispatch does not answer the call, and a dangling tool-call block is not a legal request.
- An exchange that ends with unanswered calls discharges them with `quiesce` ([[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]]), unless the life is unavailable ([[invariants/a-writer-failure-cuts-the-exarchate|writer failure]]).
- An answer that broke off with calls in it has each of them answered before the exchange goes on or ends ([[invariants/a-broken-answer-runs-nothing|a-broken-answer-runs-nothing]]).
- Admissibility is sequencing only: what the next message may be is [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]].

## Where

- `admits_new_turn` (`exarch/src/record/context/state.rs`) is true in every state but `AwaitingToolResults`. `transition`, which admits a record on replay, and `Context::is_ready`, which the live writer asks, both read it, so a live session and a replayed log cannot disagree.
- `settle_turn` answers the calls of a broken answer (`exarch/src/agent/exchange.rs`). The next accepted input's take-up already contains its `UserPrompt`; `deliberate` starts from that commit.
- `Agent::deliberate` calls `abort_unready` on return and `Agent::attempt` after an unwind (`exarch/src/agent/exchange.rs`, `exarch/src/agent/main_loop.rs`); `repair` quiesces an unready recovered context (`exarch/src/record/recover.rs`).
- Tests: `abandoned_work_is_kept_whole_and_read_whole` (`exarch/src/exarchate/agent_log/tests.rs`); `a_broken_answer_runs_none_of_its_calls_and_answers_each` (`exarch/src/agent/exchange/tests/scripted.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]].
