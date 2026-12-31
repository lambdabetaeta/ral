# Replaying the log rebuilds the live state

**Folding a validated run prefix reconstructs the durable state of every agent at that prefix.**

## Why

- Mail (a job that is stopping included), schedules, pins, model and open context are projections of the same recorded lines, each fact folded once: the forest holds lineage, epoch and closure, `ControlState` the rest.
- A slice preserves its global loci and its agent's previous touch, so filtering for one agent does not change what a record means.

## Where

- `Replay::accept` (`exarch/src/record/log.rs`) is the one fold of a sealed line, for the scan and recovery's draft; `Log::append` shares `Line::apply` and the ledger's step with it, and installs folds and context together.
- `recover::scan` (`exarch/src/record/recover.rs`), `Line::{apply, project}` (`exarch/src/record/decision.rs`), `ControlState::step_local` (`exarch/src/record/control.rs`).
- Tests: `scan_agrees_with_the_writer_after_every_line_of_every_decision` (`exarch/src/exarchate/agent_log/tests/acceptance.rs`), `resume_matches_live_after_every_edit` (`exarch/src/exarchate/agent_log/tests.rs`).

## See also

[[a-line-is-a-checked-decision-or-local-batch]], [[restart-is-not-input]], [[internals/session-record|session-record]].
