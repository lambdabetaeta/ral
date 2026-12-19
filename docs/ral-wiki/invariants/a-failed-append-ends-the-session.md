# A failed append ends the session

**The first recording failure is latched for good, and every later append returns it before writing or publishing.**

## Why

- After a failed write the file may end in a partial line, and the in-memory commit count and byte cursor stop naming the file. Appending again could bury the tail or mint loci that point at the wrong bytes.
- The latch also ends the life bound to the writer, from whichever thread latched, so no agent keeps acting on facts it could not record. The record keeps everything before the failure and can be resumed.
- An encoding failure, a failed sync and a poisoned append lock latch the same way; a failed append advances neither the commit count nor the cursor.

## Where

- `Log::fail`, `Log::sync_failed` and `Log::check_available` latch into one `FirstFailure<Unavailable>`; `Log::append` returns the standing cause before it seals the line (`exarch/src/record/log.rs`). `FirstFailure::latch` keeps the first cause and cancels the bound life (`core/src/process/first_failure.rs`).
- Tests: `log_encoding_failure_is_typed_latched_and_never_appended_or_published`, `poison_is_latched_unless_a_failure_came_first` (`exarch/src/record/log/tests.rs`); `a_failed_writer_preserves_its_commits_until_explicit_resume`, `a_failure_ends_the_life_bound_to_its_writer` (`exarch/src/record/seam/tests.rs`).

## See also

[[internals/session-record|session-record]], [[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]], [[invariants/a-commit-is-published-under-its-append|a-commit-is-published-under-its-append]].
