# The agent is never told less than is shared

**What the agent was told about the shared folders advances only after a prefaced prompt is recorded and settled, and a rewind or a fold resets it to unknown, so the agent may be told more than necessary but never less.**

## Why

The preface is the agent's only word of the shared folders. A rewind can cut the very message that carried it, and a fold put a gist in its place, so what the agent read becomes unknown, and the next preface restates the whole map.

## Where

- The gate holds `told` and `Shell::{Original, Restarted, Told}`: `told` becomes the shared map only when the prefaced prompt is recorded (`Note::Heard`), its exchange ended (`Read`) and the job's settlement is certified; `forget` sets it to unknown at a made rewind and at a `Folded` row, which a rebind's line carries too (`desktop/src/assistant/gate.rs`). `prompt::preface` with an unknown telling states every folder without change notes (`desktop/src/assistant/prompt.rs`).
- Pinned by `a_restart_is_told_with_every_change_until_a_telling_is_read` and `a_forgotten_preface_tells_the_whole_map_and_a_told_restart_afresh` and `a_fold_tells_the_whole_map_again_with_or_without_copied_lines` (`gate.rs`), and `nothing_is_said_when_the_agent_was_told_what_is_shared` (`prompt.rs`).

## See also

[[internals/a-folder-change|a-folder-change]], [[decisions/261125_hot-shared-folders|hot-shared-folders]].
