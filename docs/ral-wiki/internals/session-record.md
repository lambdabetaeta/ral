---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
anchors: [AgentLog::seam, Emitter::commit_to, ControlState, Log::append, Log::sync, Log::attach_with, Publisher, WeakSender, Reader::since, Blocks::try_step, Scrollback::commit, context::resume]
---

# Session record: one seam, one log

**A session's one durable source is `sessions/<id>/record.jsonl`: one seam appends sealed commits, and every fold reads the same records in commit order.**

- `AgentLog::seam` lends the `record::Emitter`; a producer that outlives the borrow may retain a clone of the same seam. The context, control state, scrollback and exported transcript are folds or renderings of the same log.
- Posting and taking are distinct transitions. A take commits the consumed posts with their prompt or command records; lending the posts is not a transition of the log.
- The decision is [[decisions/260814_one-seam-one-log|one-seam-one-log]]; the commit boundary is [[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]].

## The seam

**One commit is one sealed line, and every append goes through `Log::append`.**

- `Emitter::commit` takes non-control records and returns the `Commit`, each record located by a `Locus` of `(commit, index)`, the line's byte range and its sum; `emit` commits one record. It asserts that no record is `Control`: control lines go only through `begin` and `commit_to`.
- `Emitter::begin` appends the head with its inheritance, if any, and system prompt, then opens and steps `ControlState`. `Emitter::commit_to` appends a control line with its non-control tail before stepping the cell's state. A failed append changes no fold; refusal of an authored line is an invariant failure, not a recoverable transition ([[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]]).
- `Log::append` holds the writer's mutex across four steps: refuse if the latch stands; seal the records under one timestamp and sum; write the one line; advance the commit count and byte cursor and publish the whole commit as one `Signal::Commit` if a sink is attached ([[invariants/a-commit-is-published-under-its-append|a-commit-is-published-under-its-append]]).
- `Emitter::transient` takes the same mutex but writes no line and takes no commit number: a `Signal::Transient` is live-only and has no replay path.

## Publication

**The fleet feed delivers observations; only the log supplies catch-up.** `Port` and `Signal` form a local interface, distinct from the engine protocol.

- The fleet pairs one feed with one immutable `Publisher`. Each launched agent's log gets a sink for its id. The host owns the feed; the publisher has only a weak sender and acquires no sender lease, so an unread `Born.reader` cannot retain the queue through its log.
- `Log::attach_with` enqueues `Born`, installs the one sink and publishes the current `Synced` watermark under the append lock. If that mutex is poisoned, `Born` is still announced, with no sink or watermark. For a healthy log, `Reader::since` covers the pre-attachment commits; later appends publish in log order. The reader's cursor and watermark distinguish catch-up from certification.
- Publication does not wait for a consumer. Receiver drop closes the queue and releases its contents outside the queue lock. It neither ends agents nor stops the sink from metering usage at append. There is no publisher replacement: a consumer recovers missed commits from the log, not from the transients.

## Durability

**Append publishes provisionally; a sync certifies a prefix; the first failure ends the life.**

- **One latch holds the writer's first failure** ([[invariants/a-failed-append-ends-the-session|a-failed-append-ends-the-session]]). `FirstFailure<Unavailable>` is a leaf lock beside the append mutex; latching ends the home bound by `Emitter::bind`. The terminal guard syncs once more, then publishes any recording failure as `Fault` and includes it in `Died` through the publisher independently of the log sink.
- **A sync certifies a prefix** ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]). The watermark starts at zero: surviving bytes prove no earlier sync. `Log::sync` notes the last commit under the append lock, releases it, and runs `sync_data` under a separate sync mutex. It rechecks the latch, then publishes `Signal::Synced` under the append lock. Adjacent syncs coalesce; appends do not acquire the sync mutex. The sync mutex stays held through latching and publication, so concurrent syncs cannot miss a one-shot write-back error.
- `Log::create` syncs the session directory, and a quarantine syncs its sidecar and directory before it trims the live file. `App::own` opens the application's directories with `OwnDir::xdg_synced`, which syncs created entries and writable held ancestors.
- A transcript mutation that cannot record is `Uncommitted::Unavailable`, which ends the session; `Uncommitted::Refused` leaves the session usable without recording.

## Four record classes and a live edge

**A fact is recorded in the one class that can say it; the vocabulary is closed, and a fold that does not recognise a record refuses the session.**

- `Transcript` drives the model fold: the system prompt, prompts and steering lines tagged by `Voice`, harness `Import`s, a fork's `Inherited` link, assistant messages, `ToolDispatched`, individual `ToolResult`s, and the context edits `Evicted`, `Rewound` and `Cleared`. Dispatch changes the fold but adds no provider message; dispatch and result records are quiet in the view.
- `Control` is the agent's state: `SessionStarted` (the head; its `grants` are the narrowings above the launch ceiling that the agent's first engine held, sealed, which every later engine of the agent boots under and exarch never reads, [[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]), `SessionResumed`, `JobOpened` and `JobSettled`, `Status`, `Posted`, `Taken` and `Withdrawn`, `Scheduled` and `Unscheduled`, `ModelChanged` and `WindowNarrowed`. `Mail`, `Schedules` and `Model` fold it.
- `Display` is presentation data with no protocol form: `Answer` and `Thinking` lines, `ToolCall`, `Verdict`, `HarnessCall`, `Observation`, `Change`, `Card`, `Done`, `SubagentDone`, `Context`. Some cover ground a `Transcript` record also covers, because they are recorded at a different moment: `Answer` and `Thinking` land line by line while the model streams, before any `AssistantMessage` exists; a shell `ToolCall` shares the dispatch line and its `Verdict` shares the result line. Cards and observations carry data, not rendered marks.
- `Forensic` records observations without changing the session folds: `SessionEnded`, request shape (`TurnStarted`), usage, cancellation, provider errors and retries, nudges, notes, `EngineReplacing` (drawn as a system note, and on synod's trunk as a warning), `EngineDisconnected` and `TeardownFailed`. The record encodes the two engine events under distinct tags: `engine_replacing` and `engine_disconnected`.

## Folds and replay

**A fold is a pure step over one record; live and replay take the same step.** Folds see no commit boundary.

- `record::replay` drives any `Fold` over `Log::read`, which yields one commit at a time and flattens it, so a resume holds the memo it builds, never the file. An unparseable or unrecognised record is a `Refusal`, never a silent skip.
- The context fold steps only `Transcript` records, applied live by `AgentLog::advance` in line order after the seam returns and by `context::resume` from disk. Its structure (turns, evictions, the frontier, rendering) is [[internals/context-fold|context-fold]].
- `ControlState` seeds `Mail`, `Schedules` and `Model` from the head and steps them in order on each subsequent record. A second head is refused. Replay discards the whole state on refusal, since a component may have stepped before another refuses ([[invariants/replaying-the-log-rebuilds-the-live-state|replaying-the-log-rebuilds-the-live-state]]).
- `Model` is the model in force. `ModelChanged` installs a choice and clears narrowing; `SessionResumed` installs the launch choice and keeps narrowing only for the same model name; `WindowNarrowed` must name the model in force and tighten its window (`Model::narrows`, used by the writer and the fold alike). The effective window is the smaller of catalog and narrowing.
- The view fold is `Blocks`, below.

## The view fold and the frontends

**A frontend is a fold over the one log.** Headless and the TUI use `Blocks`; Synod projects records of a commit directly.

- `Blocks::try_step` folds one witnessed record (`step` is its live form and panics on a refusal, which is an authorship bug) and returns the `Delta` and the blocks that left the window. A record whose `Seq` was already folded is `Quiet`, so redelivery is harmless.
- `Delta` is `Opened` (a block at the tail), `Grew` (the tail's lane or burst thinking grew), `Joined` (a member joined the tail), `Observed(i)` (an effect joined a call of the burst at block index `i`), `Patched(i)` (a verdict settled it), `Rewound`, `Cleared` or `Quiet`.
- **Grouping is the fold's.** A `Burst` holds deliberation and the calls it ordered, with each call's effects and verdict. Consecutive changes of one delivery kind form one run; an observation no call owns and barriers are blocks of their own.
- **A foreground effect joins the call still running.** It attaches to the last call made, past intervening cards and notes, until that call's verdict. A deferred observation stands alone, and a deferred change cannot extend a foreground change run. A call absorbs repeated facts once. `Block`'s constructor is private to the fold.
- **The fold's window is the only window.** `BLOCKS_WINDOW` bounds the resident blocks; what leaves the fold leaves the screen, and no frontend keeps a second trim. The window is a bound on memory, never the transcript: the full transcript is rendered from the file on demand.
- A producer's cut means nothing. `record/stream.rs` cuts prose and reasoning at newlines before the seam, and the fold joins consecutive records of one lane into one block; the open line is drawn inside the block the fold's own rule says will absorb it (`takes_answer`, `takes_thinking`), so the record that completes it changes the text and not the picture.
- Beside the blocks the memo holds ambient facts no block draws: cumulative usage from `UsageDelta` rows, and the `Model` in force, stepped by the same control records.
- A `bus::Sink` receives each whole commit. Headless uses the default ordered record walk; Synod projects the line as one webview update. The TUI drains the feed on its own cadence and steps `Scrollback::commit` per agent ([[map/exarch/tui|tui]]). The graphic the blocks become is [[design/transcript-graphic|transcript-graphic]].

## Resume, clear and export

**Resume and a live tab are one construction.**

- `context::resume` checks the head and folds `Context` and `ControlState` before quarantining a torn tail, so a refused resume leaves the file as found ([[invariants/a-damaged-line-ends-the-record|a-damaged-line-ends-the-record]], [[invariants/the-record-only-grows|the-record-only-grows]]). A missing `record.jsonl` is a named refusal, not an empty session.
- `AgentLog::human_children` names each root to reopen with the grants its head records, which its fresh engine boots under. `AgentLog::reopen` answers any interrupted batch before committing a separate line: `SessionResumed`, `Withdrawn` for every pending post, `JobSettled` for an open job and `Unscheduled` for every booking, with a forensic note naming the withdrawn inputs; `System` is recorded again only if the freshly built prompt differs. Debt for what was taken but not answered survives. No helper, shell worker or timer revives.
- A tab's `Scrollback` is a cursor counted in commits: `Scrollback::commit` steps the next commit, ignores one heard twice and otherwise catches up from the file, so birth, a gap and a resumed session read history as if it had arrived live. A resumed root reads only the bytes that predate this run, draws the "resumed" note at that boundary, then catches up the new run.
- `/clear` commits `Transcript::Cleared` on the engine fence line ([[internals/agent-lifecycle|agent-lifecycle]]); a failed commit ends life through the latch. The view fold drops every block and opens `BlockKind::Cleared`; the file keeps everything.
- **A transcript is rendered from a certified, fixed prefix.** `/export` takes a `Snapshot` through `Reader::snapshot`, which requires the writer's watermark to cover the extent; no frontend syncs a live file. Standalone `exarch export` accepts a session directory or `record.jsonl` only of an inactive run under the run's existing lock; it syncs the source and its held directories before creating any output. Both replay the snapshot through the scrollback's `Mirror`, each block forced whole, and never read a torn tail.

## See also

[[internals/context-fold|context-fold]], [[internals/agent-lifecycle|agent-lifecycle]], [[design/agents|agents]], [[design/context|context]], [[design/residency|residency]], [[map/exarch/frontend|frontend]], [[map/exarch/tui|tui]], [[map/exarch/cards|cards]], [[invariants/an-exchange-ends-ready|an-exchange-ends-ready]].
