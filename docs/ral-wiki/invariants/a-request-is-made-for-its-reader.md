# A request is made for its reader

**Each attempt takes the credential, makes the reader from it, fits the log to that reader, and labels the reply with him: `request = f(log, reader)`.**

## Why

- The reader of a request is the writer of its reply, so one label serves for both: `ReplyAuthor`, the credential's signer, the model and the digest of the tools. The log keeps what was said, as it was said, with the label beside each reply; `f` compares two labels, turn by turn, and asks whether this reader may see that writer's thoughts, and whether those call ids are his own.
- What is fitted at another moment, to what was chosen then, is sent to somebody else once a key, a model or a grant has changed in between, and a service refuses it.
- A turn's form depends on the turn, the folds that reached it and the reader, never on a later turn. So until a fold, a rewind or a clear, the messages for one reader are his last ones and more, byte for byte, also when he comes back after another. The cache marks move on; they are no part of what is signed or cached.
- **Ids.** A Claude takes only letters, digits, `_` and `-`, and no id twice, where Gemini's answers count from `call#ral#0` each time. So a call of another maker's goes under its turn and its place in it, `t12_0`, in the call and in its result alike. A model's own ids go back unchanged, whatever their form, and every Claude keeps every Claude's, for their thoughts are signed over them. The credential does not count for ids: a key is a new signer after each resume.
- genai takes a request by value, so one that outlived its attempt would only be cloned. Each attempt makes its own, and no history is copied twice.

## Where

- `Reader` (`exarch/src/provider/thinking.rs`): `Provider::reader` makes one, for whoever weighs the context and for each attempt, which puts the signer of the credential that it sends in the label. `Reader::fit` has one caller, `Context::messages_of` (`exarch/src/record/context/render.rs`), so what is weighed is what is sent.
- `Provider::complete` (`exarch/src/provider/stream.rs`) calls `Request::transcript` with the reader, inside the attempt; key, address, messages and label are locals of it. `manufacture` (`exarch/src/provider/genai_request.rs`) puts the messages into genai's request and marks them for the cache: the prompt, the last message, and the one before the newest reply. The last request ended there, so that mark costs nothing, and the next request finds it even if a fold takes the newest turn.
- `Agent::deliberation` lays the grant before it weighs the context, so the tools it is weighed for are those that the request carries.
- Tests: `a_thought_is_sent_to_who_can_read_it` (`exarch/src/headless/tests/bound.rs`), before a server that refuses as the makers do; `each_attempt_sends_what_the_account_holds_then` (`exarch/src/provider/credential.rs`); `a_request_only_grows_between_folds_and_the_file_folds_to_the_same` (`exarch/src/exarchate/agent_log/tests/laws.rs`), for three readers.
- Not covered: a gateway that serves a Claude without ids; none is known.

## See also

[[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]], [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]], [[internals/provider-fault-recovery|provider-fault-recovery]], [[map/exarch/provider|provider map]].
