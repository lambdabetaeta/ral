# Resume admission is read-only

**Resume scans and admits a run under its existing lock before modifying its log, archive or scratch.**

## Why

- Valid bytes do not imply an eligible launch: the recorded roots, grants, schedules, evidence and requested headless seed must also admit it.
- Only absence, a held lock or ineligible lineage or lifetime justify skipping a discovery candidate; damage, I/O and admission failures are reported rather than hidden by an older run. Later engine preflight still precedes any log or archive mutation.

## Where

- `locked_scan`, `select_resume` and `run_local` (`exarch/src/lib.rs`); `recover::admit_resume` (`exarch/src/record/recover.rs`); `Host::resume` (`exarch/src/host.rs`).
- Tests: `resume_selection_skips_only_ineligible_candidates_and_never_repairs`, `headless_admission_refusals_leave_the_run_archive_and_scratch_alone` (`exarch/src/lib.rs`), `chat_preflight_refuses_before_quarantining_the_torn_tail` (`exarch/src/agent/build/tests/resume_refusals.rs`).

## See also

[[a-damaged-line-ends-the-record]], [[restart-is-not-input]], [[retrying-recovery-preserves-its-decisions]].
