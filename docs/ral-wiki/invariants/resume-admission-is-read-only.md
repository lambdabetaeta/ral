# Resume admission is read-only

**Resume scans and admits an exarchate under its existing lock before it modifies the log or scratch, and writes the log only after preflight and planning have finished.**

## Why

- Valid bytes do not imply an eligible launch: the recorded roots, names, grants, schedules, evidence and requested headless seed must also admit it.
- A root that cannot reopen refuses the resume. A helper that cannot is closed by the plan, never by a partial write.
- Only absence, no words, another setting or, for an interactive launch, a headless run's or an app's log justify skipping a discovery candidate; a held lock, damage, I/O and admission failures are reported rather than hidden by an older exarchate.

## Where

- `locked_scan`, `select` and `admit_resume` (`exarch/src/exarchates.rs`); `recover::{admit, plan}` (`exarch/src/record/recover.rs`); `preflight` (`exarch/src/agent/recover.rs`); `Host::resume` (`exarch/src/host.rs`).
- Tests: `resume_selection_skips_only_ineligible_candidates_and_never_repairs`, `headless_admission_refusals_leave_the_exarchate_and_scratch_alone`, `a_root_that_cannot_reopen_leaves_the_file_unchanged`, `a_resume_passes_over_a_log_without_words_and_not_one_that_is_damaged` (`exarch/src/exarchates/tests.rs`), `chat_preflight_refuses_before_truncating_the_torn_tail` (`exarch/src/agent/build/tests/resume_refusals.rs`), `a_stop_between_preflight_and_commit_leaves_the_record_unchanged` (`exarch/src/host/tests/resume.rs`).

## See also

[[only-a-final-tear-permits-tail-repair]], [[restart-is-not-input]], [[retrying-recovery-preserves-its-decisions]].
