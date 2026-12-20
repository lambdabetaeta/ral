# A damaged line ends the record

**From the first torn, non-JSON or sum-failing line of `record.jsonl` nothing is read, and no append lands after it.**

## Why

- A crash promises only that a completed sync preserves its prefix; bytes past it have no write order, so a whole-looking line after a damaged one proves nothing.
- A line is one commit sealed by its sum ([[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]]). Damage is a line the seal cannot vouch for; a well-formed line of another shape, or a sealed commit whose records this exarch does not read, is foreign and refused, never quarantined.
- Appending behind damage would bury it mid-log, so resume quarantines the tail first ([[invariants/the-record-only-grows|the-record-only-grows]]).

## Where

- `Log::complete_len` ends at the first line whose `Unsealed::damaged` holds; `Log::read` never parses past it; `Log::extent` refuses an append onto a torn tail. A reader with a fixed extent, such as `Log::since`, refuses an early EOF instead of shortening the prefix (`exarch/src/record/log.rs`).
- Tests: `every_byte_after_the_first_damage_is_torn`, `a_torn_last_line_is_never_read`, `reopening_for_append_refuses_a_torn_tail`, `a_foreign_line_before_damage_is_still_refused`, `live_catch_up_refuses_a_missing_or_unterminated_commit` (`exarch/src/record/log/tests.rs`); `a_torn_last_commit_is_quarantined_whole` (`exarch/src/record/seam/tests.rs`).

## See also

[[internals/session-record|session-record]], [[invariants/the-record-only-grows|the-record-only-grows]].
