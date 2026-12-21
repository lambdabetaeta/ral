---
verified_at_commit: 4ed1aba61e8438a1e44efe6efa0a4225cb82e89c
verified_at_date: 2026-12-21
anchors: [RunLog, RunLog::decide, Decision, accept, Forest, Seq, Cursor, Emitter::attach, Log::ensure_synced, Log::with_admission, Reader::since, Reader::snapshot, Blocks::try_step]
---

# Session record: one writer per run

**One run has one writer for `record.jsonl`; it builds, accepts and appends each decision as one sealed line, then projects ordered slices for the participating agents.** The consequences for lives and engines are in [[design/agents|agents]]; the source map is [[map/exarch|exarch]].

## Acceptance and installation

- A line has one timestamp, a sum over its exact body bytes and a newline. Each row names its agent. `Seq` names the physical line and a slot on that line; a `Locus` also records its byte range and sum. Projections never renumber slots.
- `RunLog` holds one writable file handle, from exclusive founding publication or from the locked scan on [[internals/resume|resume]]. Its forest records each head, human root, current epoch, last line and any close line; it allocates identities even when births leave gaps. Attachments and volatile seals are not durable closes.
- A line is what its decision writes: `Decision::entries` builds the flat line from the pre-state, and `accept` admits a line only if that rebuild equals it byte for byte, or it is a local line of one agent. `accept` then steps copies of the participants' control folds and validates transcript transitions against context. A birth links context only with a witness from its actor ([[internals/context-fold|context-fold]]). A message, report or subtree close cannot leave half its durable effects on another line.
- Under the writer lock `RunLog::decide` checks health and seals, builds, accepts, writes, then installs the stepped control states and forest change. Authorship refusal writes nothing and cuts the affected human-root trees; an encode, write, sync or live evidence-read fault latches the writer failure and cuts the run. A sealed or closed agent returns `Ended`, not a new recording fault ([[invariants/a-line-is-what-its-decision-writes|decision rebuild]], [[internals/cancellation|cancellation]]).
- `Control` determines mail, schedules, model and lineage; `Transcript` determines model context. `Display` supplies presentation and `Forensic` supplies observations such as errors, usage and engine events. Neither supplies authority for a decision. Recovery uses the same `accept` and folds to read the surviving prefix; it does not run its effects.

## Publication and certification

- The append meters usage once and enqueues at most one event with the ordered slices for attached agents, without waiting for the consumer. A closing agent is included in that line's publication before it is detached. The weak sender cannot keep the feed alive through a queued reader ([[invariants/a-commit-is-published-under-its-append|commit publication]]).
- Attachment checks health, scope, seals and certification of the birth. `Born` carries both the written cursor for catch-up and the certified watermark. Normal transients require attachment; terminal `Died` and `Fault` use the publisher directly.
- The written cursor is provisional. A sync captures it before flushing, then advances the single run-wide watermark to that captured cursor, never to a racing append. The sync lock serializes this through publication of `Synced`, even with no attached agents. A covered certification check still checks writer health.
- Certify before each model attempt or shell dispatch, and before returning a durable acknowledgement. Joins on an existing boundary, such as a read of a report or a close observer, wait only if the target line is not covered. A dirty owner about to park certifies its own last line and rechecks; a clean owner does not flush a streaming sibling. Failed certification after append means written but uncertain, not permission to resend.
- Certification is not permission to start work: after any blocking sync, the relevant admission checks health, openness, attachment and scope against the seals. OAuth refresh, model catalog fetches for a live switch and quota reads also need admission, but carry no agent-authored content and do not introduce their own certification boundary. An admitted request can be cancelled, not undone.

## Readers and views

- A `Commit` outside the writer is one agent's slice with the previous line that touched that agent. A tab ignores redelivery, steps a contiguous slice directly and reads a gap only through the triggering slice. Its physical cursor still crosses lines belonging solely to other agents. This preserves the order of descendant closures and the epoch that superseded them.
- `Blocks` groups observations into the foreground call until its verdict; deferred observations stand apart. A `SessionClosed` can settle a resident unverdicted call as failed for display, without inventing a result. The view window bounds memory, not the exportable transcript ([[design/transcript-graphic|transcript graphic]]).
- A resumed tab recalls up to the pre-reconciliation cutoff before showing the resume marker and catching up to attachment. Live export opens a fixed certified prefix without flushing; standalone export validates under the run lock, selects an agent, and syncs the source and its held directories before creating output. Both render the selected agent's projection.

## See also

[[internals/agent-lifecycle|agent lifecycle]], [[internals/resume|resume]], [[map/exarch/frontend|frontend]], [[map/exarch/tui|tui]].
