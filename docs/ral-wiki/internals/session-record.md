---
verified_at_commit: dbb9e994d13b56b9476a77a1a14a493f7db25245
verified_at_date: 2026-12-19
anchors: [Emitter::commit, Emitter::commit_to, Log::append, Log::sync, FirstFailure, Folds, Replay, Blocks::try_step, Delta, BLOCKS_WINDOW, Scrollback::commit, context::resume]
---

# Session record: one seam, one log

**A session's one durable source is `sessions/<id>/record.jsonl`: one seam appends sealed commits, and every fold reads the same records in commit order.**

- Workers author facts through one cloneable `record::Emitter`. The model's context, the agent's mail, schedules and model, each frontend's blocks and the exported transcript are folds or renderings of that file.
- The bus is delivery, not a second authority: a consumer that misses a signal reads the file.
- A posted input and its later admission to the transcript are two facts, each recorded when it happens.
- The decision is [[decisions/260814_one-seam-one-log|one-seam-one-log]]; the commit boundary is [[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]].

## The seam

**One commit is one sealed line, and every append goes through `Log::append`.**

- `Emitter::commit` takes non-control records and returns the `Commit`, each record located by a `Locus` of `(commit, index)`, the line's byte range and its sum; `emit` commits one record. It asserts that no record is `Control`: control lines go only through `begin` and `commit_to`.
- A control line is appended by `Emitter::begin` (the head `SessionStarted`, returning the `Mail`, `Schedules` and `Model` that `control::seed` makes) or by `Emitter::commit_to(Folds, line, tail)`: append, then step the three borrowed folds, so a failed append steps nothing. `Folds` is held only by the cell under its lock and by reopen ([[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]]).
- `Log::append` holds the writer's mutex across four steps: refuse if the latch stands; seal the records under one timestamp and sum; write the one line; advance the commit count and byte cursor and publish the whole commit as one `Signal::Commit`. Usage is metered at that publication, so a muted child still counts.
- `Emitter::transient` takes the same mutex but writes no line and takes no commit number: a `Signal::Transient` is live-only and has no replay path. `Transient` is outside `Record`: token and thinking deltas, state changes, boundaries, deaths, live pins and resources, and recording faults.

## Durability

**Append publishes provisionally; a sync certifies a prefix; the first failure ends the life.**

- **Append and publish are one critical section** ([[invariants/a-commit-is-published-under-its-append|a-commit-is-published-under-its-append]]). The publisher is attached, weak and replaceable, because the log outlives any one bus; with none attached a record is published nowhere and a mirror reads it with `Reader::since`.
- **One latch holds the writer's first failure** ([[invariants/a-failed-append-ends-the-session|a-failed-append-ends-the-session]]). `FirstFailure<Unavailable>` is a leaf lock beside the append mutex; latching ends the home bound by `Emitter::bind`. Producers do not announce it. The owner's terminus syncs once more, which fails with the latched cause, announces it once as `Transient::Fault` on the independent fleet sink and returns it in `Died { failures }`.
- **A sync certifies a prefix** ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]). `Log::sync` notes the last commit under the append lock, releases it, and runs `sync_data` under a separate sync mutex. It rechecks the latch, then publishes `Signal::Synced` under the append lock. Adjacent syncs coalesce, and appends never wait for disk IO. The sync mutex stays held through latching and publication, so concurrent syncs cannot miss a one-shot write-back error.
- A new writer's watermark starts at zero: surviving bytes prove no earlier sync. Attach publishes the current watermark before any later commit, and `Reader::since` returns it beside the cursor.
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
- The context fold is `Context::step` over `Transcript` records, applied live in line order after the seam returns and by `context::resume` from disk. Its structure (turns, evictions, the frontier, rendering) is [[internals/context-fold|context-fold]].
- The control folds are `Mail`, `Schedules` and `Model`, driven by `Folds`; `Replay` rebuilds all three from the head, refusing a second head or a transition the live fold would refuse ([[invariants/replaying-the-log-rebuilds-the-live-state|replaying-the-log-rebuilds-the-live-state]]). The cell that holds them, jobs, posts, debt and reports are [[internals/agent-lifecycle|agent-lifecycle]].
- `Model` is the model in force. `ModelChanged` installs a choice and clears narrowing; `SessionResumed` installs the launch choice and keeps narrowing only for the same model name; `WindowNarrowed` must name the model in force and tighten its window (`Model::narrows`, used by the writer and the fold alike). The effective window is the smaller of catalog and narrowing.
- The view fold is `Blocks`, below.

## The view fold and the frontends

**A frontend is a fold over the one log: it steps its own `Blocks` memo with each record, acts on the `Delta` that step reports, and draws blocks it cannot mint.**

- `Blocks::try_step` folds one witnessed record (`step` is its live form and panics on a refusal, which is an authorship bug) and returns the `Delta` and the blocks that left the window. A record whose `Seq` was already folded is `Quiet`, so redelivery is harmless.
- `Delta` is `Opened` (a block at the tail), `Grew` (the tail's lane or burst thinking grew), `Joined` (a member joined the tail), `Observed(i)` (an effect joined a call of the burst at block index `i`), `Patched(i)` (a verdict settled it), `Rewound`, `Cleared` or `Quiet`.
- **Grouping is the fold's.** A `Burst` holds deliberation and the calls it ordered, with each call's effects and verdict; consecutive changes form one run; an observation no call owns and barriers are blocks of their own.
- **An effect joins the call still running.** It attaches to the last call made, past whatever landed since, until that call's verdict; one arriving after the verdict (a worker's) stands alone. A call absorbs a repeat of one fact (the same path read, argv and status, or pattern and scope) once, so an effect list's length is its count. A frontend only glosses and draws. `Block`'s constructor is private to the fold.
- **The fold's window is the only window.** `BLOCKS_WINDOW` bounds the resident blocks; what leaves the fold leaves the screen, and no frontend keeps a second trim. The window is a bound on memory, never the transcript: the full transcript is rendered from the file on demand.
- A producer's cut means nothing. `record/stream.rs` cuts prose and reasoning at newlines before the seam, and the fold joins consecutive records of one lane into one block; the open line is drawn inside the block the fold's own rule says will absorb it (`takes_answer`, `takes_thinking`), so the record that completes it changes the text and not the picture.
- Beside the blocks the memo holds ambient facts no block draws: cumulative usage from `UsageDelta` rows, and the `Model` in force, stepped by the same control records.
- Frontends read blocks through `BlockKind`, never the record vocabulary. A `bus::Sink` receives `fact(id, record)` for each record of a commit within one `accept`: headless keeps one memo for its root and prints what each step opened. The TUI drains the feed on its own cadence and steps `Scrollback::commit` per agent ([[map/exarch/tui|tui]]). The graphic the blocks become is [[design/transcript-graphic|transcript-graphic]].

## Resume, clear and export

**Resume and a live tab are one construction.**

- `context::resume` checks the head, folds `Context` and `Replay`, and checks any outstanding dispatch line before quarantining a torn tail, so a refused resume leaves the file as found ([[invariants/a-damaged-line-ends-the-record|a-damaged-line-ends-the-record]], [[invariants/the-record-only-grows|the-record-only-grows]]). A missing `record.jsonl` is a named refusal, not an empty session.
- `AgentLog::human_children` names each root to reopen with the grants its head records, which its fresh engine boots under. `AgentLog::reopen` answers any interrupted batch before committing a separate line: `SessionResumed`, `Withdrawn` for every pending post, `JobSettled` for an open job and `Unscheduled` for every booking, with a forensic note naming the withdrawn inputs; `System` is recorded again only if the freshly built prompt differs. Debt for what was taken but not answered survives. No helper, shell worker or timer revives.
- A tab's `Scrollback` is a cursor counted in commits: `Scrollback::commit` steps the next commit, ignores one heard twice and otherwise catches up from the file, so birth, a gap and a resumed session read history as if it had arrived live. A resumed root reads only the bytes that predate this run, draws the "resumed" note at that boundary, then catches up the new run.
- `/clear` commits `Transcript::Cleared` through the owner between joining helpers and swapping engines ([[internals/agent-lifecycle|agent-lifecycle]]); a failed commit ends life through the latch. The view fold drops every block and opens `BlockKind::Cleared`; the file keeps everything.
- **A transcript is rendered from a certified, fixed prefix.** `/export` takes a `Snapshot` through `Reader::snapshot`, which requires the writer's watermark to cover the extent; no frontend syncs a live file. Standalone `exarch export` accepts a session directory or `record.jsonl` only of an inactive run under the run's existing lock; it syncs the source and its held directories before creating any output. Both replay the snapshot through the scrollback's `Mirror`, each block forced whole, and never read a torn tail.

## See also

[[internals/context-fold|context-fold]], [[internals/agent-lifecycle|agent-lifecycle]], [[design/agents|agents]], [[design/context|context]], [[design/residency|residency]], [[map/exarch/frontend|frontend]], [[map/exarch/tui|tui]], [[map/exarch/cards|cards]], [[invariants/an-exchange-ends-ready|an-exchange-ends-ready]].
