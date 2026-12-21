# A line is what its decision writes

**The log accepts a line only if it is exactly what its decision writes against its pre-state, compared as encoded bytes in physical order, or a local one-agent line of permitted rows.**

## Why

- A decision's parameters are canonical, so `entries` is injective and `of` reads the decision back from the line; the rebuild, not the reading, is the proof. Display and forensic rows confer no authority.
- A local line has one participant and no deciding record. Local `Withdrawn` names only human, surface and wakeup posts; `Transcript::Import` is decision-only; a fire's successor requires a cron booking.
- One `accept` runs on live append, scan and the recovery dry run. It steps copies; the writer installs the result only after the append succeeds, so a refusal changes neither disk nor the folds.
- Outside `record`, only `RunLog::decide` appends a decision; the seam's local entries refuse a line that reads as one.

## Where

- `Decision::{of, entries, line, require}`, `local_line`, `Pre`, `Stepped`, `accept` and `opening_mail` (`exarch/src/record/decision.rs`), `shared_encoding` (`exarch/src/record/log/raw.rs`), `RunLog::decide` and `Emitter::{local, commit, commit_to}` (`exarch/src/record/seam.rs`) and `recover::{scan, dry_step}` (`exarch/src/record/recover.rs`).
- Visibility enforces the restriction to `decide`: `entries`, `line`, `accept` and the sealing write are private to `record`.
- Tests: `sealed_decisions_cannot_omit_pairings_or_smuggle_other_authority`, `authority_is_unchanged_when_presentation_rows_vary`, `every_decision_that_require_accepts_reads_back_from_the_line_it_writes` (`exarch/src/record/session/tests/decision.rs`), `a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree` (`exarch/src/record/seam/tests.rs`).

## See also

[[replaying-the-log-rebuilds-the-live-state]], [[a-commit-is-published-under-its-append]], [[internals/session-record|session-record]].
