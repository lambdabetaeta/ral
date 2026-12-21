# A commit is published under its append

**An append with attached participants publishes their slices as one event under the writer lock, in record order.**

## Why

- A consumer sees one decision, not independently ordered notifications of its sides; catch-up reads the same slices with their original loci.
- Attachment records a cursor and certification watermark under the same lock, so a consumer knows which prefix to read before following the feed.

## Where

- `RunLog::decide` (`exarch/src/record/seam.rs`), `Log::attach` (`exarch/src/record/log.rs`); `<Arc<Publisher> as Publish>::commit` (`exarch/src/bus/emitter.rs`).
- Tests in `exarch/src/record/seam/tests.rs`: `a_line_publishes_once_with_ordered_participants_and_distinct_previous_touches`, `attachment_is_ordered_with_its_cursor_and_certificate_and_no_initial_synced_event`.

## See also

[[internals/session-record|session-record]], [[a-line-is-what-its-decision-writes]], [[no-outside-action-outruns-its-sync]].
