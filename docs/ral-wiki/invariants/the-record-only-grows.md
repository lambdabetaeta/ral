# The record only grows

**No line of `record.jsonl` before its first damage is ever rewritten or removed; a damaged tail is moved whole to `record.jsonl.crash`, synced, before anything is appended.**

## Why

- Every turn that leaves the model's context, by eviction, `/clear` or `/rewind`, is kept as an address into this file, and a fork's link addresses its parent's file the same way. Each address is a byte range sealed by the line's sum, so a rewritten or removed line would make a pointer refuse, or answer with a neighbour.
- A recorded edit therefore changes what the model sees by appending a record; nothing is truncated, compacted or rotated.
- A tail is not a record: an unterminated, non-JSON or sum-failing line was never sealed, and the lines after it are never read ([[invariants/a-damaged-line-ends-the-record|a-damaged-line-ends-the-record]]). Moving it aside, rather than deleting it, keeps the evidence.

## Where

- `Log::extent` refuses to open for append a file that does not end at a whole commit, naming the torn byte range (`exarch/src/record/log.rs`); `quarantine_tail` copies the tail to the sidecar, syncs it and its directory, and only then trims the live file (`exarch/src/record/context/resume.rs`).
- The module doc of `exarch/src/record/context.rs` states the law for the context fold: a turn that leaves keeps the address its records were measured at.
- Tests: `resume_quarantines_every_line_from_the_first_damage_and_discovery_reads_the_prefix` (`exarch/src/record/session/tests.rs`); `a_torn_last_commit_is_quarantined_whole` (`exarch/src/record/seam/tests.rs`); `reopening_for_append_refuses_a_torn_tail` (`exarch/src/record/log/tests.rs`).

## See also

[[decisions/260814_one-seam-one-log|one-seam-one-log]], [[internals/session-record|session-record]], [[internals/context-fold|context-fold]], [[invariants/a-damaged-line-ends-the-record|a-damaged-line-ends-the-record]].
