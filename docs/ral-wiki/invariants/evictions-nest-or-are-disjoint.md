# Evictions nest or are disjoint

**Eviction spans are laminar: a run that reaches into an eviction must cover it whole.**

## Why

- Laminarity makes "the eviction that holds an item" well defined: the smallest later span covering it. The stamp set when the item departs stays correct, because any later cover contains that eviction whole.
- It makes the resident items disjoint, so the frontier is a plain id-ordered list and a request never states a turn twice.
- It is the one alignment rule the model has to learn. A larger run replaces the notes it covers, the same span rewrites a note, and a refusal names the run to write instead.

## Where

- `Context::resolve_cut` refuses a span whose `from` or `to + 1` lies strictly inside an eviction (`ContextFailure::StraddledEviction`), for the writer and, through `Context::check`, for replay (`exarch/src/record/context/fold.rs`).
- `Context::check` also refuses a `Rewound` anchor inside an eviction (`Context::rewindable`). An inherited table is the actor's own, checked for equality at birth.
- Tests: `a_run_cutting_an_eviction_is_refused`, `a_larger_run_nests_the_eviction`, `a_run_over_one_eviction_rewrites_its_note`, `rewind_withdraws_by_id_and_refuses_an_anchor_inside_an_eviction` (`exarch/src/record/context/tests.rs`); `an_inherited_table_keeps_evictions` (`exarch/src/bus/session/tests/fork.rs`); `evict_refuses_the_unclosed_turn_the_unknown_and_a_run_cutting_an_eviction` (`exarch/src/bus/session/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]].
