# Replaying the log rebuilds the live state

**Folding a validated run prefix reconstructs the durable state of every agent at that prefix.**

## Why

- Mail, schedules, model and open context are projections of the same recorded decisions. The folds agree before recovery makes any new decisions.
- A slice preserves its global loci and its agent's previous touch, so filtering for one agent does not change what a record means.

## Where

- `recover::scan` (`exarch/src/record/recover.rs`), `Line::project` (`exarch/src/record/log.rs`), `ControlState::step` (`exarch/src/record/control.rs`) and `AgentLog::advance` (`exarch/src/record/session.rs`).
- Tests: `live_slices_and_blocks_match_the_scanned_prefix` (`exarch/src/record/session/tests/acceptance.rs`), `resume_matches_live_after_a_small_edit_sequence_family` (`exarch/src/record/session/tests.rs`).

## See also

[[a-line-is-what-its-decision-writes]], [[restart-is-not-input]], [[internals/session-record|session-record]].
