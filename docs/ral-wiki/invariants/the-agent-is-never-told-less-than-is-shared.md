# The agent is never told less than is shared

**What the agent is to know of the shared folders is one brief, set under the hold of each change, and the agent adds it before any request whose context does not show it, so the agent may be told more than necessary but never less.**

## Why

The brief is the agent's only word of the shared folders. A rewind can cut the very turn that carried it, and a fold put a gist in its place. Only the context knows what the agent is still sent, so it is asked at the last moment, and nobody keeps a memory of what was said.

## Where

- `Host::brief` writes the control row `Briefed`, the newest of which stands; `Agent::deliberation` compares it with `Context::briefed` before each request, after every fold and before a retry (`exarch/src/agent/deliberate.rs`, `exarch/src/record/context.rs`).
- `Shares::tell` sets it at the start and with each change, before the hold is let go (`desktop/src/assistant/conversation.rs`); `prompt::brief` gives no two changes the same words (`desktop/src/assistant/prompt.rs`).
- Pinned by the tests of `exarch/src/agent/deliberate/tests/brief.rs`, and by those of `desktop/src/assistant/attend/tests.rs` for a change and a rewind.

## See also

[[internals/a-folder-change|a-folder-change]], [[internals/context-fold|context-fold]], [[decisions/261125_hot-shared-folders|hot-shared-folders]].
