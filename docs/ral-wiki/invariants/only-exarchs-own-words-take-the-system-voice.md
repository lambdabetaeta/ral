# Only exarch's own words take the system voice

**In mid-conversation a system message holds only what exarch itself says; whatever another agent, a worker, a guest or a model said is a user message.**

## Why

- A model gives a system message more weight. Text from a file or a guest that reached one would speak with exarch's authority.
- Words that a model chose count as its own, however short: helper names, pin keys and digests, wakeup labels. exarch passes them on beside its notice.
- A tool's result stays one, whatever exarch wrote into it. A gist's message quotes the model, so it is a user message. So is a picture's, since what a file shows is none of exarch's words.
- What is sent is a bracketed user message in the same place, since genai lifts system messages to the top of an Anthropic or Gemini request, and the prefix would change with each notice.

## Where

- `Transcript::Notice`, `Transcript::Briefed` (the host's brief), the `preface` of a prompt or a steering line and the `note` of `Transcript::Resumed` hold exarch's words, and `chat_messages` (`exarch/src/record/context.rs`) alone renders them as system messages. `Voice::Relay` marks what is passed on.
- `Nudges::react` (`exarch/src/agent/nudge.rs`), `EngineLost::told_at_rest` (`exarch/src/agent/engine_lost.rs`) and `opening` (`exarch/src/record/recover.rs`) keep the two apart.
- `manufacture` (`exarch/src/provider/wire.rs`) brackets.
- Tests: `no_reply_finish_re_nudges_up_to_budget_then_fails` (`exarch/src/agent/nudge/tests.rs`), `the_engines_own_words_are_never_in_the_system_voice` (`exarch/src/agent/engine_lost/tests.rs`), `a_system_message_is_sent_in_place_as_a_bracketed_user_one` (`exarch/src/provider/wire.rs`).

## See also

[[internals/context-fold|context-fold]], [[a-committed-message-is-admissible-to-every-provider]], [[the-agent-is-never-told-less-than-is-shared]].
