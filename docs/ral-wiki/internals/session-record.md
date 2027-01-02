---
verified_at_commit: a2d93beeb
verified_at_date: 2027-01-02
anchors: [Exarchate, Exarchate::certify, Log::append, Line, Decision, Line::apply, Line::project, Forest, Emitter::attach, Emitter::with_admission, AgentDirectory::act, Window, Hub]
---

# Session record: one writer per exarchate

**One exarchate has one writer for `record.jsonl`: it checks each line, writes it sealed, folds it, then projects ordered slices for the participating agents.** The consequences for lives and engines are in [[design/agents|agents]]; the source map is [[map/exarch|exarch]].

## Lines

A *line* is one of two things:

- a *decision*: an act that crosses agents, changes a life, fires a schedule, stages a seed or reopens a session, as typed fields;
- a *local batch*: rows one agent writes alone. The row types are closed, so an illegal row cannot be built.

Its *projection* is a function of the line alone: the rows each agent's readers see, in physical order. `Seq` names the line and a slot in that projection; a `Locus` adds the line's byte range and sum. Rows the folds can derive are not spelled out: a close, dismissal, clear or opening writes no job settlement, unscheduling or descendant status.

A listener's birth (`BirthKind::Listener`) holds what it listens to. Each post of what its server says (`LocalSender::Server`) moves the cursor in its own line, so an event is in the mail exactly when the cursor has passed it; a post without a cursor ends the listening.

The log's enums are tagged externally: serde reads an internally tagged record through its own buffer, which recurses on the native stack for a deep reply value.

**A payment is one line with what it goes with**: the agent's status and the parent's notice, and with them the settlement of its job or the row of its reply, and the ID of the reply's post.

A `Decision::Post` names a post on the board by its ID and holds the notice that each of those tagged reads; the post itself is in the board's file beside the log, `board.sqlite`, and no fold reads it ([[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]]). It shows its author a row only if that still lives, and may name nobody. The ledger keeps the greatest ID that a line has named ([[invariants/a-post-is-durable-before-a-line-names-it|a-post-is-durable-before-a-line-names-it]]).

A local batch may carry `LocalControl::Asked`, the number of a window's action, by which that window learns that it was taken. The row moves no agent's state and no view shows it, so a line of it alone is legal.

`Control` rows determine mail, schedules, pins, the brief on the folders (`Briefed`, the newest standing), what was typed of the sandbox (`Sandboxed`, likewise; [[internals/resume|resume]]), model and lineage; `Transcript` rows determine model context, a picture's bytes included (`Looked`, `Attached`), so nothing the model is sent lies outside the file. A queued message holds its pictures too, in `Control` ([[design/context|context]]). `Display` supplies presentation and `Forensic` supplies observations such as errors, usage and engine events. Neither of the last two supplies authority for a decision.

A `HarnessCall` row in `Display` is one act of an agent's shell, and recovery and the audit tell it in words (`act_line`). An MCP call's (`mcp_call`) is written and certified before the request is sent, so it says that the call may have run, not that it succeeded; a call refused before then has the row of a refusal, and no second row follows either ([[design/mcp|mcp]]).

The first line also says if the exarchate is headless (`returns`), its place (`place`), if its shells were in a virtual machine (`machine`) and if its agents have tools (`tools`; only a chat's have none). Its tag bears the log's number (`start_35`), which the window protocol shares, so a log of another number is refused at that line. Place, machine and tools are together the `ShellLocation` that a resume needs ([[internals/resume|resume]]). Readers see none of them. A `Briefed` line carries, with its text, every sharing of a folder so far (name, path as shown, whether it is read-only, and what is proved of it once taken back) and, where it answers a change, the `FolderOutcome`; the app's page draws it. What a restoring may share again is not that list alone ([[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]]).

## An answer

**While an answer streams it is a state of the agent, and the log hears of it once, when it ends.**

| the answer | what the log gets | what follows |
|---|---|---|
| ends | one line: the message, whole | its calls, or the agent quiesces |
| is stopped | one line: the prose said so far as the message, without thoughts or calls; a `Notice` that it was stopped there; `Cancelled` | the next prompt |
| is stopped before any prose | `Cancelled` | the next prompt |
| is cut short by a dismissal | as if stopped, without `Cancelled` | the message that wakes the agent |
| breaks ([[internals/provider-fault-recovery|provider fault recovery]]) | nothing of it; one `Retried` for each request that fails | the request is made again while patience lasts |
| is cut at the output limit, or by a full context | one line, as if it had ended | its calls are answered *not run* |

- A crash in mid-answer loses the unfinished text from the scrollback. The agent never had it.

## The log and its lock

- The log is a plain value: the written cursor, the forest, every agent's control state (mail, schedules, [[design/pins|pins]], the brief, model and what a listener listens to), what was spent, and the file. All but the file is a `Ledger`, which folds any log from its stored lines alone, without transcripts. The forest records each lineage, human root, current epoch, last line that touched it and any close, and allocates identities even when births leave gaps. The agent that began the log is never closed (`seal`, which alone makes a close), so every log has an open human root.
- One lock holds the log, the live state of every living agent, and the volatile marks: cut roots, attachments, the certified cursor and the exarchate's end. The file never states them ([[invariants/one-lock-surrounds-the-exarchate|one lock surrounds the exarchate]]).
- `Log::append` applies the line to the folds, encodes it, checks its transcript rows against the writer's context (an opening's turn among them: it is the next), writes, then installs the folds and the context. A refusal at any step before the write changes nothing. Live decisions take their fields from the builders that recovery's planner also uses. The builders hold the policy and `apply` only the laws the folds and readers rely on, so an older line stays readable after a choice changes ([[invariants/a-line-is-a-checked-decision-or-local-batch|a line is checked]]).
- A window's action is judged under the same lock (`AgentDirectory::act`). What a window had sent before it came back over a new link is void, and dropped ([[design/window|window]]). An action that cannot be done (the agent has ended, the job to stop is over, nothing is queued to take back, a `/dismiss` of the first agent, a command for a dismissed one) is refused and writes nothing. Otherwise one line bears `Asked` and the effect of the action, written before the lock is let go and certified by the caller, so a stop waits for no sync. A Stop's line holds `Stopped`, and a queue's withdrawal beside it; a `/dismiss`'s is the decision itself, which bears the number.
- A failed exarchate returns its failure. A line that names a closed agent returns `Ended`, and one that names a cut agent the cut's cause. Neither cuts anything, since a thread may still write before its scope is cancelled. A refused line is an authorship bug: it returns the refusal and cuts the human-root trees it names. A failed write, sync or interrupted-call evidence read latches the exarchate's failure and cuts the exarchate, as does a panic under the lock ([[internals/cancellation|cancellation]]). The latch is set under the exarchate's lock and checked before every append, so no line follows a partial one.
- A birth records only that its child inherits; the child's context is made from its actor's ([[internals/context-fold|context fold]]). A post's notices, a report or a subtree close cannot leave half its durable effects on another line.
- A recovery scan folds each line with `Replay::accept`, through the same `Line::apply` and ledger step as the writer; it runs no effects.

## Publication and certification

- The append gives `Live` its slices and the new cursors in one change, without waiting for a reader; so does each advance of the certified cursor ([[invariants/a-commit-is-published-under-its-append|commit publication]]).
- Attachment checks health, scope, cuts and that the birth line is certified, and tells `Live` of the birth. Transients require attachment; a death and a silent shell go to `Live` directly. A death is one change: its cause, why the agent could not record, if so, and what went wrong. Nothing is heard of the agent after it. `AgentDirectory::reach`, the hub and headless read it. What was spent is folded from the lines, by the same `Ledger` in the exarchate, a window and a resume.
- The written cursor is provisional. `Exarchate::certify(line)` returns at once for a covered line, even after the exarchate has failed. Otherwise one sync at a time samples the written cursor, flushes outside the lock and advances the certified cursor to that sample, never to a racing append. Appends proceed during a sync; a failed or panicked sync latches the failure and wakes every waiter. Asking for a line not yet written is an error that latches nothing.
- Certify before each model attempt or shell dispatch and before returning a durable acknowledgement. An owner about to park certifies its own last line, not a streaming sibling's, and syncs for no row that its worker surfaced.
- Whoever is about to release a line has it certified first: headless its reply, the agent that switched its model choice before saving it (never over a later line's, `LaunchConfig::saved_model`), a window a copy or an export, the desktop a settled job's end. A failure is reported and nothing is released. Drawing may show provisional lines. A window does not wait: it asks, holds the copy, and does it when it hears that the line is certified.
- Failed certification after append means written but uncertain, not permission to resend.
- Certification is not permission to start work: after any blocking sync, the admission check looks again at health, openness, cuts, attachment and scope. OAuth refresh, model catalogue fetches for a live switch and quota reads need admission too, but carry no agent-authored content and have no certification boundary of their own. An admitted request can be cancelled, not undone.

## Readers and views

- A window folds the log's own lines, in order, into one `Ledger`, and draws each agent's slices of them; there is one source, so there is no gap to mend. `Live` says how far the log has come and what no line says: each agent's unfinished text, what it is doing, whether it is gone. A `Commit` is one agent's slice of a line.
- A session gets its tab once its birth is certified, and one closed, or under a root cut in memory, when the window came gets none ([[design/window|window]]). A resumed session's marker is told as the window passes the log's length at the resume, so its slices from before precede it.
- `Blocks` groups observations into the foreground call until its verdict; deferred observations stand apart. A `SessionClosed` can settle a resident unverdicted call as failed for display, without inventing a result. The view window bounds memory, not the exportable transcript ([[design/transcript-graphic|transcript graphic]]).
- A live export takes a second stream of the log, from its start to the certified line, and writes the file where the window is. Standalone export takes no lock: it validates the record up to its last whole line, whether or not the exarchate lives, selects an agent, and syncs the source and its held directories before creating output. Both render the selected agent's projection.

## See also

[[internals/agent-lifecycle|agent lifecycle]], [[internals/resume|resume]], [[map/exarch/frontend|frontend]], [[map/exarch/tui|tui]].
