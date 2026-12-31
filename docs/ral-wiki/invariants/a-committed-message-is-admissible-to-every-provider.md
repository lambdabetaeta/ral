# A committed message is admissible to every provider

**Every message of the model projection serialises to a request every supported provider accepts: it is repaired or refused as it is committed, and fitted to its reader as it is sent.**

## Why

- The projection is re-serialised on every later request, so one bad commit wedges the exarchate on a strict backend for good.
- Admission makes call ids distinct within a message, and no more: it retains the first occurrence of each nonempty one, and an empty or repeated one becomes the first free `{id}{n}`. Whether an id is legal is the reader's question, answered as it is sent ([[invariants/a-request-is-made-for-its-reader|a-request-is-made-for-its-reader]]). It sends those ids to execution with the original arguments, but records `{}` for arguments that are not JSON objects.
- A picture is made only if every service takes it: PNG or JPEG that decodes whole, its size and sides. One looked at is refused at `exarch-look` (`Picture::of`), and a pasted one is made to fit (`Picture::fitted`). The exarchate does not decode what a window posts, so a window that is not exarch's could post one that no service takes. A model that cannot see is sent a line instead. A decoder more forgiving than a provider's, and a count of pictures no service states alike, remain: `/rewind` removes them.
- An assistant message with nothing substantive is empty in the log, and is sent with the text `(no content)`. Blank prose and reasoning alone are not substantive. So the log says truly that the model said nothing. Its thoughts that may be sent back go before that text, so that it need not think them again.
- A message of pictures alone has no words, and no empty text is sent for it, since a service refuses that.
- The writer refuses invalid call ids and answers out of call order. Replay refuses malformed sequencing rather than repairing it.
- Alternation of roles is not enforced. Consecutive same-role messages are routine (steering lines, a gist beside a prompt) and are sent as written; only the pairing of tool calls with results is judged.

## Where

- `admit_assistant` runs before `append_assistant` in `settle_turn` (`exarch/src/agent/exchange.rs`).
- `Reader::fit` (`exarch/src/provider/thinking.rs`) puts `(no content)` in; tested by `a_thought_without_an_answer_goes_back_before_the_stub`.
- `AgentLog::append_assistant`, `complete_tool_call` and `answer_call` refuse invalid ids or out-of-order answers before writing (`exarch/src/exarchate/agent_log.rs`); `transition` checks ids and sequencing on replay (`exarch/src/record/context/state.rs`).
- Tests: `admitted_call_ids_and_raw_input_diagnostics_reach_the_next_http_request` (`exarch/src/headless/tests/provider_stream.rs`); `empty_reply_commits_a_stub_not_empty_content` (`exarch/src/agent/exchange/tests/scripted.rs`); `replay_refuses_invalid_call_sequences_as_foreign_without_touching_the_file` (`exarch/src/exarchate/agent_log/tests/acceptance.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[internals/context-fold|context-fold]], [[internals/provider-fault-recovery|provider-fault-recovery]].
