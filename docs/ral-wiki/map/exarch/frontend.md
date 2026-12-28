---
generated_at_commit: 8995dbcb6
generated_at_date: 2026-12-28
covers_paths: [exarch/src/bus.rs, exarch/src/bus/action.rs, exarch/src/bus/action/, exarch/src/bus/channel.rs, exarch/src/bus/channel/, exarch/src/bus/emitter.rs, exarch/src/bus/emitter/, exarch/src/bus/live.rs, exarch/src/bus/live/, exarch/src/bus/post.rs, exarch/src/bus/publisher.rs, exarch/src/bus/run.rs, exarch/src/bus/agent_log.rs, exarch/src/bus/agent_log/, exarch/src/bus/signal.rs, exarch/src/bus/sink.rs, exarch/src/bus/sink/, exarch/src/record.rs, exarch/src/record/, exarch/src/headless.rs, exarch/src/headless/]
---

# Map: exarch / frontend

**A frontend reaches agents through the run and never holds one; these files are the bus, the record and the headless frontend.** Headless holds an `AgentDirectory`, never an agent or a launch; the TUI and the desktop are windows ([[design/window|window]]). `agent_directory.rs` and `lib.rs` are on [[map/exarch|exarch]]; `host.rs` and the mailbox are on [[map/exarch/agent|agent]].

## Bus

The flow is [[internals/session-record|session-record]].

- `bus.rs`: the agent/frontend boundary, inbound posts and outbound signals.
- `bus/run.rs`: `Run`, one lock over the `Log`, the state and names of live agents ([[map/exarch/agent|agent]]), the cut roots and the certified cursor, with the root scope and the publisher, which holds `Live`, beside it; `Guard::{append, decide, local, live_agent, cut}` and `Run::{certify, attach, record, reach, with_admission, address, named, survey, cut_open, exit_run}`.
- `bus/action.rs`: judges a window’s `UserAction` by its `ActionId`, through `AgentDirectory::act`, and reports refusals as `Declined`.
- `bus/emitter.rs`: `Emitter`, the handle on the `Run` fixed to one agent, `Emitter::{emit, commit, transcribe, attach, certify, with_admission}`.
- `bus/agent_log.rs`: `AgentLog`, one agent's authoring handle and owner-local transcript fold: `born`, `begin_tool_call`, `complete_tool_call`, `quiesce`; `Uncommitted`.
- `bus/signal.rs`: `Signal::{Commit, Born, Transient, Log}`; a commit carries one line's attached agent slices, `Log` a `LogCursors`.
- `bus/sink.rs`: `Sink::accept` routes the feed to `commit` (one agent slice, by default stepping `fact`), `born` and `transient`.
- `bus/channel.rs`: `BusSender`, `BusReceiver`, `WeakSender`, and `MERGE_TEXT_CAP` (256 KiB).
- `bus/publisher.rs`: `FleetBus::session` pairs the feed with one `Publisher`, which writes `Live` as it sends.
- `bus/live.rs`: `Live`, how far the run is and what its agents do that no line says: where the log stood when the run began, its cursors, the run's usage, `LiveStates` and the troubles, under one lock and one condvar (`wait`, `look`, `wake`). `LiveStates` keeps each agent's unfinished text, vitals and the cause of its death; `SentStates` is how far one reader has been told, and `LiveUpdate`, `TextUpdate` and `Vitals` are what it is told.
- `bus/post.rs`: inbound vocabulary: `ContextRead`, `ContextRewrite`, `AgentOutcome`, `Source` and `ScheduleId`.

## Record

- `record.rs`: `Record` (`Control`, `Transcript`, `Display`, `Forensic`), the rows one agent writes (`LocalRow`, `Authored`, `SideRow`, `LocalControl`, `LocalTranscript`), `Lineage`, `Life`, `Sender`, `EnquiryAction`, `Transient`, `Recorded` with `Seq` and `Locus`, `Cursor` and `Commit`; of the folders, `Brief`, `RecordedFolder`, `Proof`, `FolderChange`, `Survivors` and `FolderOutcome`. `record/control.rs`: `ControlState`, whose `shared` is what a restoring may share again.
- `record/decision.rs`: `Line` (a `Decision` or one agent's local rows), `Birth` and `BirthKind`, `Line::{apply, project}`, `PreState` and `Refusal`.
- `record/decision/build.rs`: the builders on `PreState` and the opening policy, `opening_mail` and `opens`.
- `record/log.rs`: `Log`, `Ledger` (the folds, from stored lines alone), `Replay`, `Draft`, the physical lines, `LocusReader` and `Unavailable`; `record/log/raw.rs` seals and opens lines. A line is read and written by its serde; `record/message.rs` is the one hand-written form, a model's message.
- `record/remote.rs`: `RemoteEngine`, `MachineBoot` and `Token`: an engine at a [[design/places|place]] as the log names it, folded by `Replay::engines`.
- `record/forest.rs`: `Forest`, `Node` and `Forest::subtree`, the run's lineage and ID allocation.
- `record/control.rs`: `ControlState::{open, step_local}`; `record/{mail,schedules,model}.rs` hold its `Mail`, `Schedules` and `Model` (`mail.rs` also groups pending posts into items, a run of human posts being one), and `control.rs` its `Pins`.
- `record/recover.rs`: `scan`, `ValidatedTree`, `admit`, `plan` and `Recovery::commit` ([[internals/resume|resume]]).
- `record/context.rs` and `record/context/`: `Context`, transcript stepping; `tree.rs` holds the turns and gists (`Tree`), `copied.rs` the lines exarch copies, `render.rs` what is sent, `outline.rs` where it divides, `span.rs` a run of turn ids, `state.rs` the sequencing automaton, `transcript.rs` what `exarch-context` reads ([[internals/context-fold|context-fold]]).
- `record/inflight.rs`: `evidence`, `act_line` and `WITNESS_LIMIT` (40 observation or change rows).
- `record/mail.rs`: the texts of a message and a wakeup, each made and read back in one place.
- `record/event.rs`: `Event::of` and `Sign` ([[design/transcript-graphic|transcript-graphic]]).
- `record/view.rs`: `Blocks`, `BlockKind`, `Delta`, with no cap on blocks: only a clear or a rewind drops one, and memory grows by about 0.8 kB a block (75 MB at 100,000, measured Dec 2026). The view fold alone decides what a block is, what a call owns and how long a block lives; a printer keeps only what it derives, in the block's slot, so its cache lives and dies with the block. A rewind and its preview share one cut rule, `rewind_at`, which may cut inside a burst (`a_rewind_cuts_inside_a_burst`). `record/fault.rs`: a provider failure as an `Event`, and its `Remedy`. `record/non_empty.rs`: `NonEmpty`.

## Headless

- `headless.rs`: `Headless::run`, which releases a reply only once `AgentDirectory::certify` passes its line, the staged-post `Seed` tracker and `OutputFormat` for ral text or JSON. It waits on `Live` and reads from the log the root's lines since the run began (`State::begun`). Each look takes the lines first and then the states, so an answer committed before its last words were seen is completed from its line. The seed's fate ends the wait, and a death seen after it is no part of the verdict. What came and went between two looks, a silence of the shell or the last words of an attempt that broke, is not told. An answer's prose goes to stderr, as it comes if stderr is a terminal and else when it ends; stdout is the reply alone.

## See also

[[map/exarch/tui|tui]], [[map/repl/frontend|repl frontend]] (the external editor, shared with the TUI), [[map/desktop|desktop]] (a window in a program of its own).
