# No tunnel opens without its record

**`netgate` answers `200 Connection Established` only after the tunnel's admission record is written to the ledger; an unrecordable tunnel is not opened.**

## Why

The ledger is what makes a narrow host list reviewable. A tunnel the ledger never saw is an unreviewable one, so a failed or poisoned write closes the gate rather than proxying unrecorded. The origin has already been dialled when the record is written, so the guest sees no answer and the connection is dropped.

## Where

- `judge::serve` returns before the `200` when `AuditLog::record` fails (`netgate/src/judge.rs`); `record` reports a poisoned lock, a failed rotation or a failed append as `Err`, and takes back what a failed append left of its line, so that every line of the ledger is a record (`netgate/src/ledger.rs`).
- Pinned by `an_unauditable_proxy_does_not_proxy` (`netgate/tests/loopback.rs`: the guest receives no bytes, and the dial count is 1), `a_record_that_cannot_be_written_reports_err` and `a_record_cut_by_a_full_disk_leaves_no_part_of_a_line` (`ledger.rs`).

## See also

[[design/egress|egress]], [[invariants/the-guest-reaches-only-vetted-public-addresses|the-guest-reaches-only-vetted-public-addresses]], [[map/vm|vm]].
