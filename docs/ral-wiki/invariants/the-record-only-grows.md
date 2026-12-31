# The record only grows

**The validated prefix of `record.jsonl` is never rewritten or removed; resume truncates only a torn final line, in place, and appends.**

## Why

- A locus names a byte range and a slot on a sealed line. Appending preserves that address even when a turn leaves the model's context.
- A tear is no fact of the exarchate, so nothing keeps it. The truncation is synced before the batch is written, and the batch before the exarchate starts.
- A file whose length changed since the scan has another writer, and is left alone.

## Where

- `Recovery::commit` (`exarch/src/record/recover.rs`); a new exarchate publishes its initial lines as one new file, through `Draft::publish` (`exarch/src/record/log.rs`).
- Witnesses: `power_loss_drops_or_tears_only_an_uncertified_post`, `retries_at_truncation_and_after_the_sync_preserve_recovered_facts` (`exarch/src/host/tests/crash.rs`), `a_resume_whose_record_grew_after_the_scan_stages_nothing` (`exarch/src/host/tests/resume.rs`).

## See also

[[only-a-final-tear-permits-tail-repair]], [[retrying-recovery-preserves-its-decisions]], [[internals/context-fold|context-fold]].
