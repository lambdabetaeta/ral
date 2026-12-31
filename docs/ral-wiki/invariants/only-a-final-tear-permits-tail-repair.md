# Only a final tear permits tail repair

**Only an unterminated final fragment or a final line failing syntax or its sum, after a valid start line, is cut from the record.**

## Why

- Bytes beyond a certified prefix can be lost. Interior damage, foreign shapes or records, refused decisions, short reads before the measured end, and I/O errors refuse the exarchate instead of shortening it.
- A missing `record.jsonl` means the exarchate is unpublished; an empty or torn head in a published record is damage.

## Where

- `Unsealed::is_tear` and `read_lines` (`exarch/src/record/log.rs`), `recover::scan` (`exarch/src/record/recover.rs`) and `locked_scan` (`exarch/src/exarchates.rs`).
- Tests: `scan_distinguishes_a_final_tear_from_foreign_or_interior_damage`, `an_empty_or_torn_published_head_and_an_old_sealed_body_refuse_read_only` (`exarch/src/exarchate/agent_log/tests/acceptance.rs`).

## See also

[[the-record-only-grows]], [[resume-admission-is-read-only]], [[internals/session-record|session-record]].
