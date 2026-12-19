# Quiesce synthesises only what is owed

**Quiesce answers only outstanding calls and adds a capstone only after `reply`; it never invents an assistant turn on interruption.**

## Why

- An unanswered tool call makes the next request illegal. An untouched call is unrun; a dispatch proves neither entry nor completion. Its answer reports only witnessed effects and says that the call may have run.
- The fold cannot tell a `reply` from an interruption at the resting state the two share; only a record can say the exchange ended, so a reply earns one capstone assistant message.
- Anything else the harness wrote would ride forward in the model's history and be read as something the model said. An interrupted exchange is left as it lies, in the record and in the context, and the next prompt is the interruption's mark; dropping it instead would leave the model blind to what it was doing.

## Where

- `AgentLog::quiesce` (`exarch/src/record/session.rs`) uses `Context::pending_calls` and `Context::in_flight` to answer the remainder on one line. The writer checks the dispatch line before `in_flight_answer` (`exarch/src/record/inflight.rs`) reads its surviving suffix. A failed or incomplete evidence read latches the writer and appends no repair. The capstone is only for `QuiesceReason::Replied`, when not `ReadyForUser`.
- Tests: `batch_crash_cuts_repair_only_owed_answers_and_second_reopen_adds_no_tool_record` and `a_live_evidence_read_failure_latches_the_writer_without_appending_repair` and `reopen_never_invents_a_verdict_target_for_a_malformed_dispatch_line` (`exarch/src/record/session/tests/dispatch.rs`); `a_reply_keeps_its_capstone_and_stays_visible` (`exarch/src/record/session/tests.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[design/context|context]].
