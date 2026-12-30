# A thought is sent only behind its own prefix

**A signed thought is sent only to a model that can read it, and to a Claude only if everything before it is what the model had before it when it wrote the thought.**

## Why

- Claude signs each thought over all that came before it, the system prompt and the tools included. Its recent models refuse (400) a request that sends one behind anything else ([prefix checks](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)), and the older ones take no harm from its absence.
- A fold changes the prefix from its place on; so do, from the first turn, a birth (a child has its own name in its prompt), a resume under another prompt. Each of them folds. A thought is left out with all that come after it, and stays out; one thought later was signed over its absence. A change of the tools offered, as between two services of which one has a hosted search, folds nothing: each thought is compared with the tools of the request, turn by turn, and those written under others are left out until their tools come back. `/rewind` and `/clear` take turns off the end, so what they leave stands.
- A thought may be left out with all before it or all after it, or from between two that are sent if it was not there when the later one was signed. That is what a turn under other tools is, for a reader who comes back to his own.
- No service takes a signature it did not make. Claude's documentation asks for a turn from another maker [as text and tool calls alone](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking), and for every Claude's thoughts to be kept through a switch, since the API passes over those the new model can't read. Google binds a signature to the model and the project, and OpenAI's encrypted reasoning is reported to be bound to the organization, so with the others only the same model under the same credential is sent its own. A sign-in is the same signer in every process. A key can't be named in a run log, so it counts as a new one each time it is held: after a new key, or a resume, the old thoughts stay behind.
- The other makers document no such check, and two demand thoughts back. DeepSeek wants the reasoning of every turn when a request has tools, and [refuses (400) one that leaves it out](https://api-docs.deepseek.com/guides/thinking_mode), so it is sent the plain text of another maker's too. What a turn that has none is to carry, as a stopped answer has, it does not say: we send an empty one, as pi does. Gemini from 3 on wants the signature of each step's first call [since the last prompt](https://docs.cloud.google.com/gemini-enterprise-agent-platform/models/thinking/thought-signatures); where we send none, genai puts the placeholder that Google documents for calls its API did not make. Behind OpenRouter genai puts none, so a key replaced between a Gemini's tool calls may cost that turn.

## Where

- A turn that is not intact (`Tree::intact`, `exarch/src/record/context/tree.rs`), as none is from a fold's place on, goes to a Claude without its thoughts. `reply_author`, on the row of each reply, says which model wrote it, under which tools and under which credential (`Credential::signer`, never anything of the key). `Context::rendered_for` gives both to `Reader::fit`, which compares that label with the reader's own and takes out what he can't be sent ([[invariants/a-request-is-made-for-its-reader|a-request-is-made-for-its-reader]]); the record keeps it.
- `identity::is_claude` knows the maker by the model's name on every route.
- The blocks of a tool that Gemini ran itself (a hosted search) come back as signed custom parts, which genai replays. `drop_server_blocks` sends them to their maker alone: genai would pass them to Anthropic as they stand.
- genai sends every thought first and drops a Claude's server tool blocks, so in one reply a thought that followed another block cannot be sent back: `Order` in `exarch/src/provider/thinking.rs` counts those that can, and the count is kept as `ReplyAuthor::sendable`. The message is logged whole, and `Reader::fit` leaves the other thoughts out of what is sent.
- Not covered: a router whose model name does not say that a Claude answers.
- Pinned by `exarch/src/headless/tests/bound.rs`, before a server that checks as documented, resumes under the same prompt included, and by `signed_streams_survive_durable_admission_resume_and_native_continuation` for a resume under another.

## See also

[[internals/context-fold|context-fold]], [[design/context|context]], [[design/providers|providers]].
