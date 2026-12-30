# A commit is published under its append

**An append gives `Live` its slices and the new cursors in one change, under the run lock.**

## Why

- No reader sees a line and the unfinished text it replaces apart.
- A reader learns from the cursors how far the log has grown, and reads the lines themselves from it, each decision whole, with its loci.
- An agent is told as born only once its birth line is certified, and "ended" is seen only with the last line written. A window is told of the end once that line is certified, or with the word that it is not.

## Where

- `Guard::append`, `Run::certify` and `Run::attach` (`exarch/src/bus/run.rs`), `Live::advance` (`exarch/src/bus/live.rs`).
- Tests: `a_line_is_written_once_with_ordered_participants`, `attachment_is_ordered_with_its_cursor_and_certificate`, `an_unattached_line_is_announced_and_its_certification_after_it` (`exarch/src/bus/emitter/tests.rs`), `whoever_sees_the_run_ended_sees_its_last_line` (`exarch/src/bus/live/tests.rs`).

## See also

[[internals/session-record|session-record]], [[a-line-is-a-checked-decision-or-local-batch]], [[no-outside-action-outruns-its-sync]].
