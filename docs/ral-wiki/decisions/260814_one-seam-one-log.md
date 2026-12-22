---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 1a800c9be
verified_at_date: 2026-12-22
anchors: [AgentLog::seam, Log::append, Emitter::transcribe, ControlState::step_local, fold_transcripts, Blocks::try_step, Stream, Transient]
---

# One seam, one log

**A run is recorded at one append seam; model context, control state, operational trace and screen views all project the same log.**

## Context

A conversation with two writers has two authorities. If the model history and the screen stream are written separately, restoring one need not restore the other; an operational trace beside them is a third. Each pair needs a join key, coupled rotation and a policy for half-failures.

## Decision

- **Durability follows the event, not its producer.** A frontend requests an action; it does not author the resulting facts, and a writer's handle cannot author control rows. An accepted model switch is recorded by the agent; view chrome does not enter the log.
- **Four record classes serve different readers.** Transcript supplies model context, control supplies the agent's control fold, display supplies rendered marks, and forensic rows supply evidence. Live-only events are disjoint from durable records.
- **Append orders publication.** The feed carries observations in log order; readers catch up from the log. Each agent's folds receive its projection, whether the source is the live feed or a disk scan.
- **Context edits are themselves facts.** A rewind names its target and an eviction names its span. The log retains withdrawn material and the fold decides what remains in view; no edit mutates a second copy of the context.
- **Operational evidence is a projection, not a second write.** A commit's time, lifecycle decisions and recorded stop reasons belong to the log. A resource-pressure reading is a live observation, not a persisted history.
- **Display rows are authored by the producer.** Prose and reasoning are cut at newlines before the seam, and cards and observations are recorded as data. The view need not reconstruct the producer's segmentation from the transcript.

## Rejected

- **Separate model, display and trace logs.** They require coupled rotation and can disagree. Filtered projections retain distinct uses without separate authors.
- **A mode with no log.** It makes both the writer and the fold optional throughout the system for a difference in storage lifetime, not in record semantics.
- **Editing a context mirror.** A description of an edit without its target cannot reconstruct the view; a mirror is a second state to keep in step.
- **Saving state from the screen.** The frontend would become a second author of durable facts.

## Consequences

- Some text is stored twice, once for the model and once for display. This keeps reconstruction independent of the model representation.

## Where

- `exarch/src/bus/{session,seam}.rs`: `AgentLog::seam`, `Emitter::transcribe`; `exarch/src/record/log.rs`: `Log::append`; `exarch/src/record/context/fold.rs`: `fold_transcripts`.
- `exarch/src/record/{control,view}.rs`: `ControlState::step_local`, `Blocks::try_step`; `exarch/src/bus/stream.rs`: `Stream`; `exarch/src/record.rs`: `Transient`.
