---
generated_at_commit: 4ed1aba61e8438a1e44efe6efa0a4225cb82e89c
generated_at_date: 2026-12-21
covers_paths: [exarch/src/bus.rs, exarch/src/bus/channel.rs, exarch/src/bus/channel/, exarch/src/bus/emitter.rs, exarch/src/bus/post.rs, exarch/src/bus/signal.rs, exarch/src/bus/sink.rs, exarch/src/bus/sink/, exarch/src/record.rs, exarch/src/record/, exarch/src/headless.rs, exarch/src/headless/]
---

# Map: exarch / frontend

**A frontend addresses agents through a port and observes the host's feed; these files are the bus, the record seam and the headless frontend.** A frontend holds a `Port` and a `BusReceiver`, never an agent or a launch ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]). `port.rs` and `lib.rs` are on [[map/exarch|exarch]]; `host.rs`, the mailbox and the hold are on [[map/exarch/agent|agent]].

## Bus

- `bus.rs`: the agent/frontend boundary, inbound posts and outbound signals.
- `bus/signal.rs`: `Signal::Commit` carries a line's attached agent slices; `Synced` is the run watermark; `Born` and `Transient` address one agent.
- `bus/sink.rs`: `Sink::accept` routes the feed to `commit` (one agent slice), `born`, `transient` and `synced`.
- `bus/channel.rs`: `BusSender`, `BusReceiver`, `WeakSender`, `MERGE_TEXT_CAP` (256 KiB), and the `depth` and `bytes` probes.
- `bus/emitter.rs`: `FleetBus::session` pairs the feed with one `Publisher`, which implements `Publish` and holds the run's `UsageMeter`.
- `bus/post.rs`: inbound vocabulary: `Read`, `Rewrite`, `AgentMessage`, `AgentOutcome`, `Source`, worker notices.

## Record seam

The flow is [[internals/session-record|session-record]]; the decisions are [[decisions/260814_one-seam-one-log|one-seam-one-log]] and [[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]].

- `record.rs`: `Record` (`Control`, `Transcript`, `Display`, `Forensic`), `Lineage`, `Life`, `Sender`, `EnquiryAction`, `Born` and `Transient`; `Recorded` with `Seq` and `Locus`, `Cursor`, projected `Commit` and `Publish`.
- `record/seam.rs`: `RunLog::{decide, ensure_synced, sync_through}`, agent-bound `Emitter::{attach, local, commit, commit_to}` and `Reader::{since, snapshot}`.
- `record/log.rs`: `Log`, physical `Line`, `Line::project`, `Snapshot`, `LocusReader` and `Unavailable`; `record/log/raw.rs` seals and opens lines. `record/json.rs` and `record/json/` define the typed JSON codec, including `RawEntry`.
- `record/forest.rs`: `Forest`, `Node` and `Forest::subtree`, the run's lineage and ID allocation.
- `record/decision.rs`: `Decision::{line, entries, require}`, `Pre`, `accept`, `local_line`, `context_agent` and `Refusal`.
- `record/control.rs`: `ControlState::{open, step}` and `close_line`; `record/{mail,schedules,model}.rs` hold its `Mail`, `Schedules` and `Model`.
- `record/recover.rs`: `scan`, `ValidatedTree::quarantine`, `admit_resume` and `reconcile` ([[internals/resume|resume]]).
- `record/context.rs` and `record/context/`: `Context`, transcript stepping and read-back through `Pointer` ([[internals/context-fold|context-fold]]).
- `record/session.rs`: `AgentLog::{advance, prepare_inheritance, begin_tool_call, complete_tool_call, quiesce}`; `record/inflight.rs`: `evidence`, `act_line` and `WITNESS_LIMIT` (40 observation or change rows).
- `record/view.rs`: `Blocks`, `BlockKind`, `Delta` and `BLOCKS_WINDOW` (10,000 blocks). `record/stream.rs`: `Stream`, the prose and reasoning projection. `record/fault.rs`: provider failure readouts. `record/non_empty.rs`: `NonEmpty`.

## Headless

- `headless.rs`: `Headless::run`, the staged-post `Seed` tracker, `Sink` projection and `OutputFormat` for ral text or JSON.

## See also

[[map/exarch/tui|tui]], [[map/repl/frontend|repl frontend]] (the external editor, shared with the TUI), [[map/desktop|desktop]] (Synod drives agents through the same port and feed).
