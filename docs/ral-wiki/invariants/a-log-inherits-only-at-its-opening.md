# An agent inherits only at birth

**Inheritance may occur only as the newborn's first transcript record and must equal the spawning actor's complete linked context and evictions.**

## Why

- Exact equality, including nonresident rows, proves ancestry inductively: a valid locus elsewhere in the run is not evidence that the actor owned it.
- The actor of `/branch` need not be the newborn's parent. Each dereference still checks the line's seal, global slot, source agent and transcript kind.

## Where

- `Decision::require` and `born` (`exarch/src/record/decision.rs`), `AgentLog::prepare_inheritance` (`exarch/src/record/session.rs`), `LocusReader::record` (`exarch/src/record/log.rs`) and `read_at` (`exarch/src/record/context/transcript.rs`).
- Tests: `live_and_scan_refuse_forged_inheritance_of_departed_turns` (`exarch/src/record/context/tests.rs`), `locus_reading_checks_the_global_slot_agent_kind_and_both_seals` (`exarch/src/record/log/tests.rs`), `branch_is_an_independent_root_whose_inherited_context_survives_resume` (`exarch/src/agent/build/tests.rs`).

## See also

[[a-line-is-what-its-decision-writes]], [[every-open-helper-belongs-to-its-parents-current-epoch]], [[internals/context-fold|context-fold]].
