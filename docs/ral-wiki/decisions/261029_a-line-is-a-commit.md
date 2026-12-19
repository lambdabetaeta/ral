---
status: active
verified_at_commit: 07be3f387b128199af67a1b641710c0d55cc54fa
verified_at_date: 2026-12-19
anchors: [Commit, Seq, Locus, Sum, Cursor, Log::append, Log::sync, Log::complete_len, Log::extent, LocusReader::record, Emitter::commit, Emitter::commit_to]
---

# A line is a commit

**One line of `record.jsonl` is one commit: a non-empty list of records appended together or not at all, sealed by a sum; a damaged line and everything after it are never read.**

## Context

One transition can put several facts on the log: a report commits a status, retires schedules and withdraws wakeups; resume settles a job and withdraws posts. A reader that saw half of such a transition would fold a state no live agent was ever in. Storage is crash-only: a completed sync preserves its prefix, and bytes beyond it have no promised write order. This is the unit of a write-ahead log and of a transaction log.

## Decision

- **A line is a sealed commit.** `{"sum": …, "commit": {"at_unix_ms": …, "records": [ … ]}}`. The commit is encoded once, and those bytes are both hashed and written; the timestamp is sampled once under the append lock and retained on the live and replayed commit and each of its records. Readers receive those records only after the whole line is validated; folds step them one by one in sequence order, not timestamp order.
- **The sum detects damage, not forgery.** `Sum` is the first 64 bits of blake3 as 16 lowercase hex digits: an accidental match has probability 2⁻⁶⁴, loci stay short, and hex survives JSON tools that cannot represent integers above 2⁵³. An editor who replaces both value and sum is not detected.
- **Records are externally tagged at every level.** An internally tagged enum buffers through serde's `Content`, whose replay recurses on the native stack, so a deep reply value would make its session unresumable.
- **Damage ends the record** ([[invariants/a-damaged-line-ends-the-record|a-damaged-line-ends-the-record]]). The first unterminated, non-JSON or sum-failing line begins the torn tail: nothing from it to EOF is read, later whole commits included, and resume quarantines the tail whole. A well-formed `{sum, commit}` whose sum is not 16 lowercase hex digits is a failed seal, hence damage. A damaged head cannot supply a session and is refused.
- **A foreign shape is refused, not quarantined.** Well-formed JSON of the wrong line shape, a line or body that is not an object, or a sealed commit whose records do not parse (an empty list included) refuses the session. Damage that happens to leave well-formed JSON of another shape is refused too: failing closed.
- **No append buries damage.** Reopening for append refuses a log whose tail is not a whole sealed commit, naming the torn byte range.
- **A record is addressed by `(commit, index)`.** `Seq` orders the pair lexicographically; block ids, rewind points and the view fold's high-water mark keep that order. `Locus` adds the line's byte range and sum, and a locus read refuses a range its sum does not seal before parsing. `Cursor` counts whole commits, so catch-up never resumes inside one.
- **One `Signal::Commit` carries the whole commit**, so a frontend's drain pass cannot split a commit on screen. Publication on append is provisional; `Signal::Synced` certifies a prefix ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]).

## Rejected

- **One record per line.** A multi-fact transition could be cut by a crash between its lines, and replay would fold a state the agent never held.
- **Quarantining every unreadable line.** A shape error in well-formed JSON may be a foreign or future writer, not damage; quarantining it would silently discard facts.
- **An integer sum.** JSON tools that read numbers as doubles corrupt integers above 2⁵³.

## Consequences

- The seal alone proves no stable storage; only a successful sync does.
- A hand-edited last line that breaks its sum is quarantined, not refused.
- Synod applies a commit's projected events as one ordered webview update, so the renderer cannot paint part of its narration.

## Where

- `exarch/src/record.rs`: `Seq`, `Sum`, `Locus`, `Commit`, `Recorded`, `Cursor`.
- `exarch/src/record/log.rs`: `Log::append`, `Log::sync`, `Log::complete_len`, `Log::append_to`, `Log::extent`, `LocusReader::record`; `exarch/src/record/seam.rs`: `Emitter::commit`, `Emitter::commit_to`, `Reader`.
- `exarch/src/record/context/resume.rs`: `context::resume`, which folds before it quarantines.
- `desktop/src/seam/narration.rs` and `desktop/ui/js/conversation.js`: `Narrator` and the ordered application of `ConversationUpdate::Events`.
- Tests: `a_deeply_nested_record_round_trips` and `replay_and_locus_reads_keep_the_sealed_time_even_when_it_decreases` (`exarch/src/record/log/tests.rs`).

## See also

[[internals/session-record|session-record]], [[decisions/260814_one-seam-one-log|one-seam-one-log]], [[map/exarch/frontend|frontend]].
