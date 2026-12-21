# The record only grows

**The validated prefix of `record.jsonl` is never rewritten or removed; resume archives a torn tail in full before trimming it.**

## Why

- A locus names a byte range and a slot on a sealed line. Appending preserves that address even when a turn leaves the model's context.
- Quarantine preserves the original bytes for diagnosis, not as transcript evidence. Archive and run directories are synced before truncation; on Windows this ordering is best-effort under power loss.

## Where

- `ValidatedTree::quarantine` and `archive_tail` (`exarch/src/record/recover.rs`); `OwnDir::publish` (`core/src/own.rs`).
- Witnesses in `exarch/src/host/tests/crash.rs`: `power_loss_drops_or_tears_only_an_uncertified_post`, `retries_at_quarantine_opening_and_staging_preserve_recovered_facts`.

## See also

[[a-damaged-line-ends-the-record]], [[retrying-recovery-preserves-its-decisions]], [[internals/context-fold|context-fold]].
