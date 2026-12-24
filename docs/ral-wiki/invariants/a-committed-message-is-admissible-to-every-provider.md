# A committed message is admissible to every provider

**Every message committed to the model projection is repaired or refused at the commit boundary so that it serialises to a request every supported provider accepts.**

## Why

- The projection is re-serialised on every later request, so one bad commit wedges the run on a strict backend for good.
- Admission retains the first occurrence of each nonempty call id, renaming empty and repeated ids without colliding with any id of the message. It sends those ids to execution with the original arguments, but records `{}` for arguments that are not JSON objects.
- A picture is refused at `exarch-look` unless every service takes it (`Picture::of`: PNG or JPEG that decodes whole, its size and sides), and a model that cannot see is sent a line instead. A decoder more forgiving than a provider's, and a count of pictures no service states alike, remain: `/rewind` removes them.
- A message with no substantive part becomes a one-line stub: blank prose and reasoning alone do not count as substantive. The stub is not counted as model output when deciding whether to nudge.
- The writer refuses invalid call ids and answers out of call order. Replay refuses malformed sequencing rather than repairing it.
- Alternation of roles is not enforced. Consecutive same-role messages are routine (steering lines, a gist beside a prompt) and are sent as written; only the pairing of tool calls with results is judged.

## Where

- `admit_assistant` runs before `append_assistant` in `settle_turn` (`exarch/src/agent/deliberate.rs`).
- `AgentLog::append_assistant`, `complete_tool_call` and `answer_call` refuse invalid ids or out-of-order answers before writing (`exarch/src/bus/session.rs`); `transition` checks ids and sequencing on replay (`exarch/src/record/context/state.rs`).
- Tests: `admitted_call_ids_and_raw_input_diagnostics_reach_the_next_http_request` (`exarch/src/headless/tests/provider_stream.rs`); `empty_reply_commits_a_stub_not_empty_content` (`exarch/src/agent/deliberate/tests/scripted.rs`); `replay_refuses_invalid_call_sequences_as_foreign_without_touching_the_file` (`exarch/src/bus/session/tests/acceptance.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[internals/context-fold|context-fold]], [[internals/provider-fault-recovery|provider-fault-recovery]].
