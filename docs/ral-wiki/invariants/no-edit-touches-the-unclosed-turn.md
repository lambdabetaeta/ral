# No edit touches the unclosed turn

**No gist and no read may include the turn currently being written.**

The unclosed turn is the newest turn while the protocol is mid-turn; at `ReadyForUser` there is none.

## Why

- The turn in hand can still grow: a call awaits its result, or steering is yet to land. A gist or a read that fixed it would fix a part.
- A gist over it would take the work the model is doing out from under it. The invariant is stated at the turn, the coarsest address at which it is true, so earlier turns of the same prompt can be covered and read.
- A user `/rewind` or `/clear` takes turns away and stands for none; it is admitted whenever a new turn is, and once the agent has quiesced nothing is unclosed.

## Where

- `Tree::gisted` refuses `unclosed_turn()` as an end of a stretch (`GistFault::Writing`, `exarch/src/record/context/tree.rs`); it is the newest turn, so no stretch can hold it otherwise.
- `Context::copied` never takes the newest shown node.
- `Context::closed` refuses it for `read` and for a `grep` over one stretch, and a `grep` over all skips it (`exarch/src/record/context/transcript.rs`).
- Tests: `a_transcript_read_answers_each_closed_turn_and_never_the_one_being_written` (`exarch/src/exarchate/agent_log/tests.rs`), `copied_lines_take_the_oldest_and_never_the_newest_turn` (`exarch/src/record/context/tests.rs`), `random_runs_keep_the_laws` (`exarch/src/record/context/tree/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[invariants/gists-nest-or-are-disjoint|gists-nest-or-are-disjoint]].
