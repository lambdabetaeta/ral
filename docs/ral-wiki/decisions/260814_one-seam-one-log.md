---
status: active
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
anchors: [AgentLog::seam, Emitter::commit, Emitter::commit_to, Log::append, ControlState, Context::step, Blocks::try_step, Stream, Transient]
---

# One seam, one log

**A session is recorded once, at one seam, into one append-only log, and the model context, control state and every view are projections of that log.**

## Context

A session with two writers has two authorities. When the model's log and the screen's stream are written on unrelated paths, resume restores the model's memory and not the scrollback; an operational trace beside them is a third. Each pair needs a join key, coupled rotation and a half-failure policy, and none can say which is the session.

## Decision

- **Recorded once, by what the event is.** Whether a fact is durable is decided by its kind at the seam, never by the thread that raised it. Every producer records facts through that session's seam; the screen authors none. A UI act that matters, such as a model switch, is posted to the agent, which records it as `Control::ModelChanged`; view chrome is drawn, not recorded.
- **One vocabulary, four classes.** `Record` is `Transcript` (what the provider sees), `Control` (the agent's own state), `Display` (what a reader's screen draws) and `Forensic` (evidence no fold acts on). `Transient` is the channel's disjoint other passenger and never touches the file. Names say what happened, not how it is drawn. A record no fold recognises refuses the session, so the vocabulary is a designed protocol, not a by-product.
- **Append, then publish, inside one lock.** The feed delivers observations; the file supplies catch-up ([[invariants/a-commit-is-published-under-its-append|a-commit-is-published-under-its-append]]). A failed append is a session error ([[invariants/a-failed-append-ends-the-session|a-failed-append-ends-the-session]]).
- **The context is a projection, and the record only grows.** No recorded line is removed ([[invariants/the-record-only-grows|the-record-only-grows]]). A turn that leaves the context keeps the address of its records, `/clear` and `/rewind` withdraw by recording, and an eviction states the span it took, so replay reconstructs the view. Ids are resolved once by the writer and recorded; replay reads them and infers nothing from position.
- **Every view is a fold of the log.** The model view folds `Transcript`; control state folds `Control` ([[invariants/replaying-the-log-rebuilds-the-live-state|replaying-the-log-rebuilds-the-live-state]]); a scrollback folds `Display` and `Forensic` into blocks. The live step and the replay step are one function, so resume is the live path run from the head.
- **A trace is a fold.** There is no second durable file. What the operational trace held has a truer home in the log: a per-commit clock (`at_unix_ms`), a child's `SessionStarted` and `SessionEnded`, and `stop_reason` on `AssistantMessage`. `/resources` pressure figures are not recorded: no session keeps a pressure history, and a reading is a live card.
- **Display records are authored worker-side.** `Stream` cuts prose and reasoning at newlines before the seam, and cards and observations are recorded as data, so what is recorded is what the user saw and the view fold rebuilds the marks.

## Rejected

- **Two logs, a model log and an operational trace.** Two authorities for one session: resume restores one, rotation must be coupled, and a shared timestamp is the only join. Making the trace a filtered projection keeps the file and only changes its writer.
- **A transient regime with no log.** It forces an optional writer through every record path and a second shape through the fold. Transience is where the session directory lives, a temporary directory removed at exit, not a mode of the seam.
- **Editing a mirror of the context.** `Fold` and `Drop` edits, and a compaction record that says a compaction happened without its cut, cannot be replayed into the view. A hidden mirror is a second state to keep in step; the memo is derived by the same step the file replays.
- **The screen saving state.** It makes the UI a second author of durable facts. The UI causes events; it does not save them.
- **Recording view chrome** (legend, clipboard and export acknowledgements). It is decoration of the view, not a fact about the run.

## Consequences

- Committed text is stored more than once: assistant markdown verbatim in the `Transcript` record and chopped in `Display` records; a tool result in up to three shapes. Deriving display from the transcript would need two choppers proven confluent and would re-couple the folds.
- The file grows without bound; resume reads all of it as a stream, holding only the memo it builds. Rotation is deferred until resuming a very long record is a practical problem.
- Dial state and the live open line are UI state and are not recorded.

## Where

- Seam and writer: `AgentLog::seam`, `Emitter::{commit, commit_to}`, `Log::append` (`exarch/src/record/{session,seam,log}.rs`).
- Folds: `ControlState::{open, step}` (`exarch/src/record/control.rs`), `Context::step` (`exarch/src/record/context.rs`), `Blocks::try_step` (`exarch/src/record/view.rs`).
- Producers of display records: `Stream` (`exarch/src/record/stream.rs`).

## See also

[[internals/session-record|session-record]], [[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]], [[design/context|context]], [[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]].
