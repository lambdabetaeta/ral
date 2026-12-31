# An agent inherits only at birth

**What a child inherits is its actor's context as it stood before the birth line, less a turn that still owes tool results, and nothing enters it from another agent afterwards.**

## Why

- The line says only that the child inherits. The record then cannot state an ancestry that never was, and a birth costs the same after ten turns as after ten thousand.
- Live and in replay one function makes the child's context from the actor's, so the two agree.
- The actor of `/branch` need not be the newborn's parent.

## Where

- `Context::born` (`exarch/src/record/context.rs`) is the only function that takes another agent's context; `Birth::inherits_from` (`exarch/src/record/decision.rs`) names the actor. `LocusReader::record` (`exarch/src/record/log.rs`) checks the source agent of each record that is read back.
- Tests: `a_fork_drops_partial_batches_and_keeps_complete_results_in_order`, `a_birth_line_does_not_grow_with_the_parents_turns` (`exarch/src/exarchate/agent_log/tests/fork.rs`), `scan_agrees_with_the_writer_after_every_line_of_every_decision` (`exarch/src/exarchate/agent_log/tests/acceptance.rs`), `locus_reading_checks_the_global_slot_agent_kind_and_both_seals` (`exarch/src/record/log/tests.rs`), `branch_is_an_independent_root_whose_inherited_context_survives_resume` (`exarch/src/agent/build/tests.rs`).

## See also

[[a-line-is-a-checked-decision-or-local-batch]], [[every-open-helper-belongs-to-its-parents-current-epoch]], [[internals/context-fold|context-fold]].
