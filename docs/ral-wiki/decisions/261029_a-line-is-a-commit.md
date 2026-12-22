---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 41f7f1303
verified_at_date: 2026-12-22
anchors: [Commit, Seq, Locus, Sum, Cursor, Line::project, Run::certify, LocusReader::record, Reader::since, Recovery::commit]
---

# A line is a commit

**One line of the run log is one sealed commit; readers project it by agent without changing the identity of any record.**

## Context

A single transition may have several consequences. If readers can see only part of a payment or an epoch change, they can reconstruct a state the live system never held. A completed sync preserves its prefix, but later bytes have no such guarantee.

## Decision

- **Seal the physical line.** Encode one decision or one agent's batch with one timestamp, checksum the exact body bytes and end the envelope with a newline. The checksum detects damage, not forgery. Readers validate the whole line before yielding any records.
- **Address before projecting.** A record's address is its global line number and its slot in that line's projection onto agents; its locus adds the byte range and checksum. An agent slice keeps those addresses and names the previous line that gave that agent a slice, so a gap in global numbering need not mean a gap in its history. A locus read checks that it names a transcript record for the expected agent.
- **A tear is only a suffix.** After a valid head, only a final unterminated fragment or a final line with invalid JSON syntax or a failed checksum is eligible for truncation. An empty or damaged published head, interior damage, a foreign shape, a refused line or an I/O failure refuses the record. Recovery truncates a tear in place on the held file and appends only after that.
- **Observation is not certification.** The feed carries one ordered batch of the attached participants' slices per published line. A successful sync certifies only the run prefix sampled before that sync, not a later append that raced it.

## Rejected

- **One record per line.** A crash could cut one transition in half.
- **Discarding every unreadable line.** An unrecognized format or a refused line does not authorize discarding durable facts.
- **An integer checksum in JSON.** Tools that read every number as a double cannot preserve the whole integer.
- **Internally tagged records.** Serde reads one through its own buffer, which recurses on the native stack for deep reply values. The log's enums are tagged externally, with derived serde read by core's decoder, and a refused line names its path.

## Where

- `exarch/src/record.rs`: `Seq`, `Sum`, `Locus`, `Commit`, `Cursor`; `exarch/src/record/decision.rs`: `Line::project`; `exarch/src/record/log.rs`: `LocusReader::record`; `exarch/src/record/log/raw.rs`: `enclose`, `unseal`.
- `exarch/src/bus/run.rs`: `Run::certify`; `exarch/src/bus/seam.rs`: `Reader::since`; `exarch/src/record/recover.rs`: `scan`, `Recovery::commit`; `exarch/src/bus/signal.rs`: `Signal::Commit`.
