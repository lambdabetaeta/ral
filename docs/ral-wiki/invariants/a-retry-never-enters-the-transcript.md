# A provider retry never enters the transcript

**A provider retry is a note for people; it commits no model message, whether or not prose had been shown.**

## Why

- The model cannot fix a transport fault or a rate limit, and a synthetic prompt asking it to continue from a request it never saw corrupts the conversation and the turn accounting.
- Recovery therefore stays below the transcript. An answer is recorded only when it ends, so a failed attempt has nothing to undo.

## Where

- `Delta::Retry` in `exarch/src/provider/stream.rs` is emitted as the wait for another attempt begins; `Agent::round_trip` in `exarch/src/agent/deliberate.rs` drops the failed attempt's unfinished text and records `Forensic::UsageDelta` and `Forensic::Retried` and nothing else.
- `Forensic::Retried` stands for the first failure of a request, so an outage is one line; `Event::of` (`exarch/src/record/event.rs`) reads it as a note.
- Pinned by `retried_generated_streams_record_one_unknown_attempt_and_meter_it_once` in `exarch/src/headless/tests/provider_stream.rs` (one `Retried` for a request that failed, one assistant message, no abandoned text in later requests) and `a_service_overloaded_in_its_stream_is_asked_again` in the same file.

## See also

[[internals/provider-fault-recovery|provider-fault-recovery]], [[invariants/provider-recovery-reads-types|provider-recovery-reads-types]].
