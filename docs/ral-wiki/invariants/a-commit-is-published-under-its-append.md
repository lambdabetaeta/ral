# A commit is published under its append

**A record reaches the bus only while its append to `record.jsonl` is held, so no consumer sees a fact the log does not already hold, and sees facts in log order.**

## Why

- The channel is a fast path, never the record: a consumer that falls behind or attaches late reads the file ([[internals/session-record|session-record]]), and what it reads must agree with what the channel carried.
- Publishing after the append, inside the writer's lock, fixes channel order as log order without a second sequencing mechanism. A failed append publishes nothing.
- Because the lock is held, a slow publisher delays other appenders; availability is therefore observed without that lock.

## Where

- The publisher is a field of the writer's mutex-guarded state (`Inner::sink`), and `Log::append` is the only call site of `Publish::commit`; it publishes before it drops the lock (`exarch/src/record/log.rs`). `Emitter::commit`, `commit_to` and `begin` all append through it (`exarch/src/record/seam.rs`).
- Tests: `a_commit_is_published_as_one_signal` (published loci equal the returned commit's) and `availability_observation_does_not_wait_for_publication` (the publisher runs with the append lock held), both in `exarch/src/record/seam/tests.rs`; `log_encoding_failure_is_typed_latched_and_never_appended_or_published` (`exarch/src/record/log/tests.rs`).

## See also

[[decisions/260814_one-seam-one-log|one-seam-one-log]], [[invariants/a-failed-append-ends-the-session|a-failed-append-ends-the-session]], [[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]].
