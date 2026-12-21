# One judge admits every line

**The same whole-line judgment admits live appends, validates the recorded prefix and checks simulated recovery decisions.**

## Why

- A decision contains all and only the durable facts its rule authorizes. Display and forensic rows do not establish authority.
- The judge steps copies; the writer installs the judgment only after append succeeds. A live refusal changes neither disk nor the folds.

## Where

- `judge_rows` (`exarch/src/record/judge.rs`), `Log::append_locked` (`exarch/src/record/log.rs`) and `recover::{scan, dry_step}` (`exarch/src/record/recover.rs`).
- Tests: `sealed_decisions_cannot_omit_pairings_or_smuggle_other_authority`, `payment_authority_is_unchanged_when_presentation_is_changed_or_deleted` (`exarch/src/record/session/tests/judgment.rs`), `a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree` (`exarch/src/record/seam/tests.rs`).

## See also

[[control-commits-belong-to-record-and-bus]], [[replaying-the-log-rebuilds-the-live-state]], [[a-commit-is-published-under-its-append]].
