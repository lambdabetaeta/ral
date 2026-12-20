---
generated_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
generated_at_date: 2026-12-20
covers_paths: [exarch/src/bus.rs, exarch/src/bus/channel.rs, exarch/src/bus/channel/, exarch/src/bus/emitter.rs, exarch/src/bus/post.rs, exarch/src/bus/signal.rs, exarch/src/bus/sink.rs, exarch/src/bus/sink/, exarch/src/record.rs, exarch/src/record/, exarch/src/headless.rs, exarch/src/headless/]
---

# Map: exarch / frontend

**A frontend addresses agents through a port and observes the host's feed; these files are the bus, the record seam and the headless frontend.** A frontend holds a `Port` and a `BusReceiver`, never an agent or a launch ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]). `port.rs` and `lib.rs` are on [[map/exarch|exarch]]; `host.rs`, the mailbox and the hold are on [[map/exarch/agent|agent]].

## Bus

- `bus.rs`: the agent/frontend boundary, inbound posts and outbound signals.
- `bus/signal.rs`: `Signal` (`Commit`, `Synced`, `Born`, `Transient`), tagged by `AgentId`.
- `bus/sink.rs`: `Sink`, a frontend's fold over the feed: `accept` routes a whole `commit`, whose default walks `fact` in order; `born`, `transient`, `synced`.
- `bus/channel.rs`: `BusSender`, `BusReceiver`, `WeakSender`; the queue coalesces adjacent same-agent text up to `MERGE_TEXT_CAP` (256 KiB) and replaces adjacent `State`; `depth` and `bytes` feed resource probes.
- `bus/emitter.rs`: `FleetBus::session` pairs the owned `FleetBus` with a `Publisher` holding a weak sender and a `UsageMeter`. `Publisher::{born, transient, sink}` supplies delivery; the per-agent `FleetSink` implements `Publish` and meters appends.
- `bus/post.rs`: inbound vocabulary: `Read`, `Rewrite`, `AgentMessage`, `AgentOutcome`, `Source`, worker notices.

## Record seam

The flow is [[internals/session-record|session-record]]; the decisions are [[decisions/260814_one-seam-one-log|one-seam-one-log]] and [[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]].

- `record.rs`: `Record` and its classes, `Transient`, `Seq`, `Locus`, `Sum`, `Cursor`, `Commit`, `Recorded`, `BlockId`, the `Publish` and `Fold` traits.
- `record/seam.rs`: `Emitter` (`begin`, `commit`, `commit_to`, `attach_with`, `is_synced`), `Reader` (`since` for catch-up, `snapshot`). `record/log.rs`, `record/log/`: `Log`, `LocusReader`, `Snapshot`, `Unavailable`, the seal. `record/non_empty.rs`: `NonEmpty`.
- `record/json.rs`, `record/json/`: the typed JSON encoding of log records.
- `record/control.rs`: `ControlState` (`open`, `step`) groups the `Mail`, `Schedules` and `Model` folds in `record/{mail,schedules,model}.rs`.
- `record/context.rs`, `record/context/`: the context fold, its `transition`, `pending_calls` and `in_flight` ([[internals/context-fold|context-fold]]).
- `record/session.rs`: `AgentLog`, the owner's context and borrowed `seam()` accessor: `advance`, `record_line`, `begin_tool_call`, `complete_tool_call`, `answer_call`, `quiesce`, the recorded `grants` and `human_children`.
- `record/inflight.rs`: `in_flight_answer` words the interrupted answer from surviving records. `record/replay.rs`: `replay`, `Refusal`.
- `record/view.rs`: `Blocks`, `BlockKind`, `Delta`, `BLOCKS_WINDOW`, the view fold every frontend steps. `record/stream.rs`: `Stream`, which cuts prose and reasoning into `Display` records before the seam. `record/fault.rs`: a provider failure's presentation-neutral readout over `crate::failure` ([[map/exarch|exarch]]).

## Headless

- `headless.rs`: `Headless`, a `Sink` over one root that folds its records into one `Blocks` memo and finishes on the root's synced `Status` or `Died`; `OutputFormat` picks ral text or JSON for the reply on stdout, progress on stderr.

## See also

[[map/exarch/tui|tui]], [[map/repl/frontend|repl frontend]] (the external editor, shared with the TUI), [[map/desktop|desktop]] (Synod drives agents through the same port and feed).
