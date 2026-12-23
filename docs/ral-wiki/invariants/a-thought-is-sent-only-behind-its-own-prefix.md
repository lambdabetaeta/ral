# A thought is sent only behind its own prefix

**A signed thought is sent only to a model that can read it, and to a Claude only if everything before it is what the model had before it when it wrote the thought.**

## Why

- Claude signs each thought over all that came before it, the system prompt and the tools included. Its recent models refuse (400) a request that sends one behind anything else ([prefix checks](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)), and the older ones take no harm from its absence.
- An eviction changes the prefix of what follows it; a birth (a child has its own name in its prompt) and a resume (the prompt holds the time) that of every turn. `/rewind` and `/clear` take turns off the end, so what they leave stands.
- A thought may be left out with all before it or all after it, never from between two that are sent.
- No service takes a signature it did not make. Claude's documentation asks for a turn from another maker [as text and tool calls alone](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking), and for every Claude's thoughts to be kept through a switch, since the API passes over those the new model can't read. Google binds a signature to the model and the project, and OpenAI's encrypted reasoning is reported to be bound to the organization, so with the others only the same model on the same account is sent its own.
- The other makers document no such check, and DeepSeek and Gemini refuse a request that lacks a thought, so theirs are always sent back to them. DeepSeek is also sent the plain text of another maker's reasoning. What it makes of a turn that has none is not documented; genai puts Google's own placeholder where Gemini would miss a signature.

## Where

- `Turn::moved` (`exarch/src/record/context.rs`) says that what comes before a turn has changed since it was written, set by `Transcript::System` and `Transcript::Evicted`; `thinker`, on the row of each reply, says which model on which account wrote it. `Context::rendered_for` gives both to `Provider::screen`, which takes out what the model can't be sent; the record keeps it.
- `identity::is_claude` knows the maker by the model's name on every route, and `Provider::binds_thinking` asks it.
- genai sends every thought first and drops the server's own tool blocks, so in one reply a thought that followed another block cannot be sent back: `Order` in `exarch/src/provider/thinking.rs` counts those that can, and `keep_thoughts` leaves the rest out of the committed message. Their text is in the log's `Display::Thinking`.
- Not covered: a switch between two services that offer a Claude different tools (hosted search or none) through one wire protocol, and a router whose model name does not say that a Claude answers.
- Pinned by `exarch/src/headless/tests/bound.rs`, before a server that checks as documented, and by `signed_streams_survive_durable_admission_resume_and_native_continuation` for a resume.

## See also

[[internals/context-fold|context-fold]], [[design/context|context]], [[design/providers|providers]].
