# A committed message is admissible to every provider

**Every message committed to the model projection is repaired or refused at the commit boundary so that it serialises to a request every supported provider accepts.**

## Why

- The projection is re-serialised on every later request, so one bad commit wedges the run on a strict backend for good.
- An assistant message is **repaired**: a tool call whose arguments are not a JSON object becomes `{}`, since a bare string or array re-serialises verbatim and is rejected, and a message with no substantive part (no non-blank text, no tool call, no binary) becomes a one-line stub, since an empty assistant turn is rejected once a later message follows it. The deliberation still reports `Empty`, so the nudge recovers it.
- Structure the provider constrains is **refused**: the writer commits an assistant message only after a user turn or tool results, as an assistant role, and tool results only for exactly the pending call ids.
- Alternation of roles is not enforced. Consecutive same-role messages are routine (steering lines, an eviction beside a prompt) and are sent as written; only the pairing of tool calls with results is judged.

## Where

- `admit_assistant` runs before `append_assistant` in `settle_turn` (`exarch/src/agent/deliberate.rs`).
- `AgentLog::append_assistant`, `append_tool_results` and `validate_result_ids` refuse the rest (`exarch/src/record/session.rs`, `exarch/src/record/context/state.rs`).
- Tests: `malformed_tool_arguments_are_normalised_to_object`, `empty_reply_commits_a_stub_not_empty_content` (`exarch/src/agent/deliberate/tests/scripted.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[internals/context-fold|context-fold]], [[internals/provider-fault-recovery|provider-fault-recovery]].
