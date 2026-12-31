# Quiesce synthesises only what is owed

**Quiesce answers only outstanding calls, and writes no words in the model's name but those a stopped answer had said.**

## Why

- An unanswered tool call makes the next request illegal. An untouched call is unrun; a dispatch proves neither entry nor completion. Its answer reports only witnessed effects and says that the call may have run.
- The fold cannot tell a `reply` from an interruption at the resting state the two share. Only a record can say the exchange ended, so a reply is closed by an empty assistant message.
- Anything the harness wrote in the model's name would be read as something the model said. An interrupted exchange is left as it lies, and the next prompt marks the interruption. A stopped answer keeps its prose, with a notice that it was stopped there, so the model is not blind to what it said.

## Where

- `quiesce_rows` (`exarch/src/record/context/fold.rs`) builds the owed answers for live quiescence and recovery. `inflight::evidence` (`exarch/src/record/inflight.rs`) supplies the bounded, actor-specific evidence for a dispatched call. `QuiesceReason::Cancelled` carries the prose said, and writes the message, the notice and the marker on one line, or the marker alone if the prose is blank. The empty message is only for `QuiesceReason::Replied` when not `ReadyForUser`.
- Tests: `batch_crash_cuts_repair_only_owed_answers_and_second_reopen_adds_no_tool_record` and `a_live_evidence_read_failure_latches_the_writer_without_appending_repair` (`exarch/src/exarchate/agent_log/tests/dispatch.rs`); `a_reply_closes_its_turn_with_an_answer_that_says_nothing` (`exarch/src/exarchate/agent_log/tests.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[design/context|context]].
