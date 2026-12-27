# The agent is never told less than is shared

**What the agent is to know of the shared folders is one brief, written by the line that takes each change, and the agent adds it before any request whose context does not show it, so the agent may be told more than necessary but never less.**

## Why

The brief is an agent's only word of the shared folders, and every agent of the exarchate works in them, whether or not another started it and with or without its memory. A rewind can cut the very turn that carried it, and a fold put a gist in its place. Only the context knows what the agent is still sent, so it is asked at the last moment, and nobody keeps a memory of what was said.

## Where

- An exarchate with folders to change starts with the control row `Briefed` (`Launch::starting`, `exarch/src/host.rs`), and each change writes another as it is taken (`AgentMailbox::briefed`); the newest stands. Only the first agent is written one, and every agent reads that one (`View::brief`); where no folder was ever shared, only an agent that no other agent started is told so. `Agent::deliberation` compares it with `Context::briefed` before each request, after every fold and before a retry (`exarch/src/agent/deliberate.rs`, `exarch/src/record/context.rs`).
- The text is the app's: `Shares::brief` implements `FolderHost::brief` (`exarch/src/folders.rs`), and `brief` gives no two changes the same words (`exarch/src/folders/brief.rs`).
- Pinned by the tests of `exarch/src/agent/deliberate/tests/brief.rs`, by `no_two_changes_give_the_same_text_and_a_restart_is_said_once_there_is_one` (`exarch/src/folders/brief.rs`), and by those of `desktop/src/assistant/attend/tests.rs` for a change and a rewind.

## See also

[[internals/a-folder-change|a-folder-change]], [[internals/context-fold|context-fold]], [[decisions/261125_hot-shared-folders|hot-shared-folders]].
