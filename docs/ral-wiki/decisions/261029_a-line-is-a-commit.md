---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 3c5f15b2ab7c7927404fcfb32f9ee3186ece26f9
verified_at_date: 2026-12-21
anchors: [Commit, Seq, Locus, Sum, Cursor, Line::project, Log::ensure_synced, LocusReader::record, Reader::since, ValidatedTree::quarantine]
---

# A line is a commit

**One line of the run log is one sealed commit; readers project it by agent without changing the identity of any record.**

## Context

A single transition may have several consequences. If readers can see only part of a payment or an epoch change, they can reconstruct a state the live system never held. A completed sync preserves its prefix, but later bytes have no such guarantee.

## Decision

- **Seal the physical line.** Encode one nonempty sequence of agent-labelled records with one timestamp, checksum the exact body bytes and end the envelope with a newline. The checksum detects damage, not forgery. Readers validate the whole line before yielding any records.
- **Address before projecting.** A record's address is its global line number and index on that line; its locus adds the byte range and checksum. An agent slice keeps those addresses and names the previous line that touched that agent, so a gap in global numbering need not mean a gap in its history. A locus read checks that it names a transcript record for the expected agent.
- **A tear is only a suffix.** After a valid head, only a final unterminated fragment or a final line with invalid JSON syntax or a failed checksum is eligible for quarantine. An empty or damaged published head, interior damage, a foreign shape, a refused decision or an I/O failure refuses the record. Recovery archives a tear before truncating it on the held file and appends only after that.
- **Observation is not certification.** The feed carries one ordered batch of the attached participants' slices per published line. A successful sync certifies only the run prefix sampled before that sync, not a later append that raced it.

## Rejected

- **One record per line.** A crash could cut one transition in half.
- **Quarantining every unreadable line.** An unrecognized format or a refused decision does not authorize discarding durable facts.
- **An integer checksum in JSON.** Tools that read every number as a double cannot preserve the whole integer.
- **Internally tagged records.** Buffered decoding would recurse on the native stack for deep reply values; the externally tagged representation permits the deep-value codec.

## Where

- `exarch/src/record.rs`: `Seq`, `Sum`, `Locus`, `Commit`, `Cursor`; `exarch/src/record/log.rs`: `Line::project`, `LocusReader::record`, `Log::ensure_synced`; `exarch/src/record/log/raw.rs`: `seal`, `unseal`.
- `exarch/src/record/seam.rs`: `Reader::since`; `exarch/src/record/recover.rs`: `scan`, `ValidatedTree::quarantine`; `exarch/src/bus/signal.rs`: `Signal::{Commit, Synced}`.
