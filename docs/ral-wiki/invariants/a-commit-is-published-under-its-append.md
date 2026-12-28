# A commit is published under its append

**An append with attached participants publishes their slices as one event under the run lock, in record order.**

Under that lock too `Live` takes the line and the new cursors in one change, so that no reader sees a line and the unfinished text it replaces apart.

## Why

- A consumer sees one decision, not independently ordered notifications of its sides; catch-up reads the same slices with their original loci.
- Attachment records a cursor under the same lock, so a consumer knows which prefix to read before following the feed.
- A line shown to no attached agent, and each advance of the certified cursor, is announced there too, so the feed tells every growth of the log in the order it happened.

## Where

- `Guard::append`, `Run::certify` and `Run::attach` (`exarch/src/bus/run.rs`), `Publisher::{commit, log}` (`exarch/src/bus/publisher.rs`), `Live::advance` (`exarch/src/bus/live.rs`).
- Tests in `exarch/src/bus/emitter/tests.rs`: `a_line_publishes_once_with_ordered_participants_and_distinct_previous_touches`, `attachment_is_ordered_with_its_cursor_and_certificate`, `an_unattached_line_is_announced_and_its_certification_after_it`.

## See also

[[internals/session-record|session-record]], [[a-line-is-a-checked-decision-or-local-batch]], [[no-outside-action-outruns-its-sync]].
