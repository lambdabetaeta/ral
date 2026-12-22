# A line is a checked decision or a local batch

**The log accepts a line only if it is a decision whose derived fields agree with the state before it, or one agent's rows, whose types cannot spell a decision's effects.**

## Why

- Whatever crosses agents, changes a life, fires a schedule, stages a seed or reopens a session is a `Decision`; `closed` names the proper open descendants, deepest first.
- A birth is one decision whose kind (helper, `/new` or `/branch`) fixes the child's lineage and what it carries, so no line can state one that contradicts it. The child's head row and the forest take their lineage from it.
- `LocalRow` has no inheritance, import, clear or session boundary. A local withdrawal names only human, surface and wakeup posts, and only a root books a provider reset.
- One `Line::apply` serves the live append, the scan and recovery's draft, and `Line::project` is a function of the line alone.
- A line is applied, encoded and checked against the context before it is written, so a refusal changes neither file nor folds.
- Only `bus` operations and recovery write control rows: an `Emitter` writes transcript and presentation rows.

## Where

- `Line::{apply, project}`, `Decision`, `Pre`'s builders and `Stepped` (`exarch/src/record/decision.rs`); `LocalRow` (`exarch/src/record.rs`); `Log::append`, `Replay::accept` and `Draft::push` (`exarch/src/record/log.rs`); `Emitter::{transcribe, commit, emit}` (`exarch/src/bus/seam.rs`); `Guard::append` (`exarch/src/bus/run.rs`), where a live refusal cuts the roots the line names.
- Tests: `sealed_decisions_cannot_omit_pairings_or_smuggle_other_authority`, `a_local_line_cannot_carry_what_only_a_decision_owns`, `authority_is_unchanged_when_presentation_rows_vary`, `every_decision_that_apply_accepts_reads_back_from_the_line_it_writes` (`exarch/src/bus/session/tests/decision.rs`); `every_field_that_restates_the_pre_state_is_checked_and_nothing_is_written`, `a_refusal_after_encoding_leaves_the_context_ledger_and_file_unchanged` (`exarch/src/record/log/tests.rs`); `a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree` (`exarch/src/bus/seam/tests.rs`).

## See also

[[replaying-the-log-rebuilds-the-live-state]], [[a-commit-is-published-under-its-append]], [[one-lock-surrounds-the-run]], [[internals/session-record|session-record]].
