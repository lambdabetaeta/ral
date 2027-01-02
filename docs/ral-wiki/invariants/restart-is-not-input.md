# Restart is not input

**Recovery restores an idle, interrupted or dismissed life without running its old work or treating recovered mail as new input.**

## Why

- Imported mail, the answer to a question included, becomes transcript evidence, not a new prompt or job. An explicitly submitted seed, including `--continue`, or later live input can open work; restarting alone cannot.
- Dispatch does not establish completion, and neither the record nor the exarchate's lock proves that old host processes have stopped.

## Where

- `opening` (`exarch/src/record/recover.rs`), `opening_mail` (`exarch/src/record/decision/build.rs`), `Mail::reopen` (`exarch/src/record/mail.rs`) and `Host::{resume, activate}` (`exarch/src/host.rs`).
- Witnesses: `a_seed_taken_but_not_committed_is_imported_not_dispatched_on_unseeded_resume` and `a_mid_batch_cut_keeps_the_complete_call_and_distinguishes_the_dispatched_one` (`exarch/src/host/tests/crash.rs`).

## See also

[[quiesce-synthesises-only-what-is-owed]], [[retrying-recovery-preserves-its-decisions]], [[resume-admission-is-read-only]].
