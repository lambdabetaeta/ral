# No edit touches the unclosed turn

**No eviction, cut or read-back may include the turn currently being written.**

The unclosed turn is the newest turn while the protocol is mid-turn; at `ReadyForUser`, or when the newest turn is withdrawn, there is none.

## Why

- The turn in hand can still grow: a call awaits its result, or steering is yet to land. A cut or a read that fixed it would fix a part.
- Evicting it would take the work the model is doing out from under it. The invariant is stated at the turn, the coarsest address at which it is true, so earlier turns of the same prompt remain cuttable and readable.
- A user `/rewind` or `/clear` is a withdrawal, not a cut; it is admitted whenever a new turn is, and at rest nothing is unclosed.

## Where

- `Context::resolve_cut` refuses a span containing `unclosed_turn()` with `ContextFailure::CurrentlyWritten` (`exarch/src/record/context/fold.rs`).
- `plan_forced_eviction` never names the newest frontier item, so a forced eviction cannot take it either.
- `readable` refuses the turn for `read` and a narrowed `grep`, and an unnarrowed `grep` skips it (`exarch/src/record/context/transcript.rs`).
- Tests: `evict_refuses_the_unclosed_turn_the_unknown_and_a_run_cutting_an_eviction`, `a_transcript_read_answers_each_closed_turn_and_never_the_one_being_written` (`exarch/src/bus/session/tests.rs`); `a_plan_is_the_least_prefix_that_spares_the_newest_turn` (`exarch/src/record/context/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[invariants/evictions-nest-or-are-disjoint|evictions-nest-or-are-disjoint]].
