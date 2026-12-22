# A commit is published under its append

**An append with attached participants publishes their slices as one event under the run lock, in record order.**

## Why

- A consumer sees one decision, not independently ordered notifications of its sides; catch-up reads the same slices with their original loci.
- Attachment records a cursor under the same lock, so a consumer knows which prefix to read before following the feed.

## Where

- `Guard::append` and `Run::attach` (`exarch/src/bus/run.rs`), `Publisher::commit` (`exarch/src/bus/emitter.rs`).
- Tests in `exarch/src/bus/seam/tests.rs`: `a_line_publishes_once_with_ordered_participants_and_distinct_previous_touches`, `attachment_is_ordered_with_its_cursor_and_certificate`.

## See also

[[internals/session-record|session-record]], [[a-line-is-a-checked-decision-or-local-batch]], [[no-outside-action-outruns-its-sync]].
