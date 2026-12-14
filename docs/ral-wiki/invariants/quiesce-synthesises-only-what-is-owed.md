# Quiesce synthesises only what is owed

**Quiesce records only answers to tool calls that never ran and, after `reply`, one capstone; it never fabricates a turn the model did not take.**

## Why

- An unanswered tool call makes the next request illegal, so its answer is owed. The model made the call, and "not executed" is a true answer, whatever ended the exchange.
- The fold cannot tell a `reply` from an interruption at the resting state the two share; only a record can say the exchange ended, so a reply earns one capstone assistant message.
- Anything else the harness wrote would ride forward in the model's history and be read as something the model said. An interrupted exchange is left as it lies, in the record and in the context, and the next prompt is the interruption's mark; dropping it instead would leave the model blind to what it was doing.

## Where

- `quiesce_records` computes the owed records and `AgentLog::quiesce` records them (`exarch/src/record/context/state.rs`, `exarch/src/record/session.rs`). The capstone is emitted only for `QuiesceReason::Replied` and only when the state is not `ReadyForUser`.
- Tests: `quiesce_answers_tool_calls_that_never_ran_and_nothing_else`, `abandoned_work_is_kept_whole_and_read_whole`, `abandoned_work_keeps_its_tool_turns_in_context`, `a_reply_keeps_its_capstone_and_stays_visible` (`exarch/src/record/session/tests.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[design/context|context]].
