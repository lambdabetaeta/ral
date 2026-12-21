# Retrying recovery preserves its decisions

**With the same effective inputs, retrying recovery from any surviving decision prefix converges on the same facts without duplicating recorded effects.**

## Why

- Reconciliation consumes the obligation it records: a call is answered, a booking advanced or retired, an opening resolved, and an imported post removed by ID. An unchanged staged seed keeps its ID.
- Quarantine reuses an artifact only if its bytes match the remaining tear; retry does not overwrite evidence.

## Where

- `maintenance`, `opening`, `reserved` and `archive_tail` (`exarch/src/record/recover.rs`).
- Witnesses: `fixed_clock_retry_converges_at_each_maintenance_configuration_and_stage_cut` (`exarch/src/record/session/tests/repeat.rs`), `retries_at_quarantine_opening_and_staging_preserve_recovered_facts` (`exarch/src/host/tests/crash.rs`).

## See also

[[the-record-only-grows]], [[a-report-accompanies-the-debt-it-settles]], [[restart-is-not-input]].
