# A provider retry never enters the transcript

**A provider retry is recorded as a forensic boundary drawn nowhere; it never commits a model message.**

## Why

- The model cannot fix a transport fault or a rate limit, and a synthetic prompt asking it to continue from a request it never saw corrupts the conversation and the turn accounting.
- Recovery therefore stays below the transcript. Only a failure after answer prose commits anything, and it commits the prose the model really produced.

## Where

- `Delta::Retry` in `exarch/src/provider/stream.rs` is emitted before each re-issued attempt; `Agent::round_trip` in `exarch/src/agent/deliberate.rs` seals the failed attempt's display lanes and records `Forensic::UsageDelta` and `Forensic::Retried` and nothing else.
- `Forensic::Retried` is the log's alone: `exarch/src/record/view.rs` maps it to `Delta::Quiet`.
- Pinned by `retried_generated_streams_record_one_unknown_attempt_and_meter_it_once` in `exarch/src/headless/tests/provider_stream.rs` (one `Retried` per failure, one assistant message, no abandoned text in later requests) and `a_retry_seals_the_failed_attempts_lanes` in `exarch/src/record/stream/tests.rs`.

## See also

[[internals/provider-fault-recovery|provider-fault-recovery]], [[invariants/provider-recovery-reads-types|provider-recovery-reads-types]].
